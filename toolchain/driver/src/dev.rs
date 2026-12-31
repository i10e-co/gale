//! Development supervisor and in-process loader. Never linked into an app.
use super::Options;
use check::{
    Program,
    project::{Kind, Project},
};
use std::{
    collections::BTreeMap,
    env,
    ffi::{CStr, CString, c_char, c_int, c_void},
    fmt::Write as _,
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::{ffi::OsStrExt, io::AsRawFd, net::UnixStream, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode},
    sync::atomic::{AtomicPtr, Ordering},
    thread,
    time::Duration,
};

const GENERATION_LIMIT: usize = 32;
type Result<T> = std::result::Result<T, String>;

// Private protocol: the compiler passes one inherited socket, not an open
// TCP port or an application-controlled path. Each session has a private directory
// for build products only; the application inherits its original cwd/stdio.
unsafe extern "C" {
    fn dlopen(path: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
}

static ROOT: AtomicPtr<*mut c_void> = AtomicPtr::new(std::ptr::null_mut());
type Main = unsafe extern "C" fn(i32, *const *const c_char) -> i32;

fn dl_message() -> String {
    unsafe {
        let p = dlerror();
        if p.is_null() {
            return "could not resolve a dev symbol".into();
        }
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

// Deliberately pin code *and* immutable tables until process exit. Even after
// an old frame unwinds, Gale strings, drop thunks or FFI can still point into
// the image. The supervisor enforces a generation budget before publication.
fn install(path: &Path, slots: usize, first: bool) -> Result<Option<Main>> {
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let global = if cfg!(target_os = "macos") { 8 } else { 256 };
    let local = if cfg!(target_os = "macos") { 4 } else { 0 };
    let handle = unsafe { dlopen(path.as_ptr(), 2 | if first { global } else { local }) };
    if handle.is_null() {
        return Err(dl_message());
    }
    let symbol = |name: &str| -> Result<*mut c_void> {
        let name = CString::new(name).unwrap();
        let ptr = unsafe { dlsym(handle, name.as_ptr()) };
        if ptr.is_null() {
            return Err(dl_message());
        }
        Ok(ptr)
    };
    let root = symbol("gale_dev_root")?;
    let mut table = Vec::with_capacity(slots);
    for i in 0..slots {
        table.push(symbol(&format!("gale_dev_impl_{i}"))?);
    }
    let entry = if first { Some(unsafe { std::mem::transmute::<*mut c_void, Main>(symbol("main")?) }) } else { None };
    // The fresh module cannot be executing yet. Its data cell points at our
    // one permanent atomic root. Readers use acquire loads in both backends.
    unsafe { root.cast::<*const AtomicPtr<*mut c_void>>().write(&ROOT) };
    ROOT.store(Box::leak(table.into_boxed_slice()).as_mut_ptr(), Ordering::Release);
    Ok(entry)
}

pub fn host() -> ExitCode {
    use std::os::fd::FromRawFd;
    let mut args = env::args_os().skip(2);
    let Some(fd) = args.next().and_then(|s| s.to_str()?.parse::<i32>().ok()).filter(|fd| *fd >= 3) else {
        return ExitCode::FAILURE;
    };
    let Some(dir) = args.next().map(PathBuf::from) else { return ExitCode::FAILURE };
    if unsafe { fcntl(fd, 2, 1) } != 0 {
        return ExitCode::FAILURE;
    }
    let mut control = BufReader::new(unsafe { UnixStream::from_raw_fd(fd) });
    let Ok(Some(line)) = read_line(&mut control) else { return ExitCode::FAILURE };
    let entry = match receive(&dir, &line, true) {
        Ok(Some(entry)) => entry,
        Ok(None) => return ExitCode::FAILURE,
        Err(e) => {
            eprintln!("dev: {e}");
            return ExitCode::FAILURE;
        }
    };
    if writeln!(control.get_mut(), "ready").is_err()
        || !matches!(read_line(&mut control),Ok(Some(line)) if line == "start")
    {
        return ExitCode::FAILURE;
    }
    thread::spawn(move || {
        while let Ok(Some(line)) = read_line(&mut control) {
            let result = match receive(&dir, &line, false) {
                Ok(_) => "ready",
                Err(e) => {
                    eprintln!("dev: {e}");
                    "failed"
                }
            };
            if writeln!(control.get_mut(), "{result}").is_err() {
                break;
            }
        }
        // A supervisor that exited or retired us can never send another patch.
        std::process::exit(0);
    });
    let args: Vec<_> = args.map(|a| CString::new(a.as_bytes()).unwrap()).collect();
    let mut argv: Vec<_> = args.iter().map(|a| a.as_ptr()).collect();
    argv.push(std::ptr::null());
    let status = unsafe { entry(args.len() as i32, argv.as_ptr()) };
    ExitCode::from(status.clamp(0, 255) as u8)
}

fn receive(dir: &Path, line: &str, first: bool) -> Result<Option<Main>> {
    let (version, count) = line.split_once(' ').ok_or("invalid loader request")?;
    let version = version.parse::<usize>().map_err(|e| e.to_string())?;
    let count = count.parse::<usize>().map_err(|e| e.to_string())?;
    install(&dir.join(format!("gen-{version}.so")), count, first)
}

fn read_line(control: &mut BufReader<UnixStream>) -> Result<Option<String>> {
    let mut line = String::new();
    if control.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
        return Ok(None);
    }
    Ok(Some(line.trim_end().to_owned()))
}

struct Host {
    child: Child,
    control: BufReader<UnixStream>,
    abi: String,
    generations: usize,
}
impl Host {
    fn spawn(opts: &Options, dir: &Path, abi: String) -> Result<Self> {
        let (parent, child) = UnixStream::pair().map_err(|e| e.to_string())?;
        let fd = child.as_raw_fd();
        let mut cmd = Command::new(env::current_exe().map_err(|e| e.to_string())?);
        cmd.arg("__dev_host").arg(fd.to_string()).arg(dir).arg(&opts.path).args(&opts.program_args);
        // Only this child inherits the loader socket. No allocation after fork.
        unsafe {
            cmd.pre_exec(move || {
                if fcntl(fd, 2, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let process = cmd.spawn().map_err(|e| e.to_string())?;
        Ok(Self { child: process, control: BufReader::new(parent), abi, generations: 0 })
    }
    fn send(&mut self, line: &str) -> Result<()> {
        writeln!(self.control.get_mut(), "{line}").map_err(|e| e.to_string())
    }
    fn load(&mut self, version: usize, slots: usize) -> Result<()> {
        self.send(&format!("{version} {slots}"))?;
        if read_line(&mut self.control)?.as_deref() != Some("ready") {
            return Err("loader rejected candidate".into());
        }
        self.generations += 1;
        Ok(())
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.control.get_mut().shutdown(std::net::Shutdown::Both);
        let _ = self.child.wait();
    }
}

pub fn run(opts: Options) -> u8 {
    match supervise(opts) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("dev: {e}");
            1
        }
    }
}

// Compare resolved declarations, not byte offsets or a hash. Slot numbers
// have meaning only while file/type/function IDs and substitutions agree.
// A lambda's capture names and order matter even when its types are equal.
fn abi(p: &Program, keys: &[String]) -> String {
    let mut shape = format!("{keys:?}\n{:?}\n{:?}\n", p.generics, p.impls);
    for file in &p.files {
        writeln!(shape, "{:?}", file.path).unwrap();
    }
    for t in &p.types {
        writeln!(shape, "{}:{}:{:?}:{:?}:{}", t.file, t.name, t.generics, t.kind, t.c_layout).unwrap();
    }
    for f in &p.fns {
        writeln!(
            shape,
            "{}:{}:{:?}:{:?}:{:?}:{:?}:{:?}:{:?}",
            f.file, f.name, f.impl_id, f.generics, f.params, f.ret, f.throws, f.kind
        )
        .unwrap();
    }
    for c in &p.consts {
        if !p.files[c.file].is_std || p.files[c.file].path == "std/package" {
            writeln!(shape, "{}:{}:{:?}:{:?}", c.file, c.name, c.ty, c.value.kind).unwrap();
        }
    }
    let main = &p.fns[p.main.unwrap()];
    let mut startup = p.files[main.file].src.as_bytes()[main.span.start as usize..main.span.end as usize].to_vec();
    for l in &p.lambdas {
        let owner =
            p.fns.iter().position(|f| f.file == l.file && f.span.start <= l.span.start && f.span.end >= l.span.end);
        write!(shape, "lambda:{}:{owner:?}:{:?}", l.file, l.ty).unwrap();
        for (id, expr) in &l.captures {
            write!(shape, "/{:?}:{:?}", l.body.locals[*id].name, expr.ty).unwrap();
        }
        shape.push('\n');
        if owner == p.main {
            startup[(l.span.start - main.span.start) as usize..(l.span.end - main.span.start) as usize].fill(0);
        }
    }
    // Startup has already run. Edits to it require a fresh host, but edits
    // inside callbacks it installed can be picked up on their next invocation.
    startup.retain(|b| *b != 0);
    write!(shape, "{startup:?}").unwrap();
    shape
}

type Snapshot = BTreeMap<PathBuf, Option<Vec<u8>>>;
fn changed(watch: &Snapshot) -> bool {
    watch.iter().any(|(path, old)| fs::read(path).ok().as_ref() != old.as_ref())
}
fn manifests(root: &Path, watch: &mut Snapshot, stack: &mut Vec<PathBuf>) -> Result<Project> {
    let path = root.join("gale.toml");
    watch.insert(path.clone(), fs::read(&path).ok());
    let project = Project::load(root)?;
    if stack.len() >= 256 || stack.contains(&project.root) {
        return Err("dependency cycle or depth limit".into());
    }
    stack.push(project.root.clone());
    for (name, spec) in &project.dependencies {
        let dep = project.root.join(&spec.path);
        let path = dep.join("gale.toml");
        if !watch.contains_key(&path) {
            manifests(&dep, watch, stack)?;
        }
        project.dependency(name)?;
    }
    stack.pop();
    Ok(project)
}
fn candidate(
    opts: &Options,
    dir: &Path,
    version: usize,
    watch: &mut Snapshot,
    current: Option<&Host>,
) -> Result<(String, usize, bool)> {
    let project = manifests(Path::new(&opts.path), watch, &mut Vec::new())?;
    if project.package.kind != Kind::Bin {
        return Err("dev requires a binary package".into());
    }
    let watch = std::cell::RefCell::new(watch);
    let prog = check::check(&project.entry(), &|path| {
        let bytes = fs::read(path).ok();
        watch.borrow_mut().insert(path.to_path_buf(), bytes.clone());
        String::from_utf8(bytes?).ok()
    });
    if prog.has_errors() {
        let _ = super::report_program(&prog);
        return Err("type check failed".into());
    }
    if prog.main.is_none() {
        return Err("missing main".into());
    }
    let obj = dir.join("app.o");
    let (keys, archive) = match opts.backend.as_str() {
        "native" => (native::dev_object(&prog, &obj)?, include_bytes!(env!("GALE_ARCHIVE")).as_slice()),
        #[cfg(feature = "llvm")]
        "llvm" => (llvm::dev_object(&prog, &obj)?, include_bytes!(env!("GALE_LLVM_ARCHIVE")).as_slice()),
        _ => return Err("unsupported dev backend".into()),
    };
    let shape = abi(&prog, &keys);
    let reset = current.is_none_or(|h| h.abi != shape || h.generations >= GENERATION_LIMIT || keys.is_empty())
        || prog.files.iter().any(|file| !file.is_std && file.src.contains("staticWord"));
    let image = dir.join(format!("gen-{version}.so"));
    let runtime = dir.join("libgale.a");
    let mut link = Command::new("cc");
    link.arg(&obj).arg("-o").arg(&image);
    if prog.files.iter().any(|f| f.is_std && f.path == "std/durable/adapters/sqlite") {
        link.arg(if cfg!(target_os = "macos") { "-lsqlite3" } else { "-l:libsqlite3.so.0" });
    }
    let http = prog.files.iter().any(|f| f.path == "std/http");
    if cfg!(target_os = "macos") {
        link.arg("-dynamiclib");
        if !reset {
            link.args(["-undefined", "dynamic_lookup"]);
        }
        if http {
            link.args(["-framework", "Security", "-framework", "CoreFoundation"]);
        }
    } else {
        link.args(["-shared", "-Wl,-Bsymbolic", "-ldl", "-lpthread"]);
    }
    if reset {
        fs::write(&runtime, archive).map_err(|e| e.to_string())?;
        if cfg!(target_os = "macos") {
            link.args(["-Wl,-u,_main"]);
        } else {
            link.args(["-Wl,-u,main"]);
        }
        link.arg(runtime);
    }
    if cfg!(target_os = "linux") {
        if http {
            link.args(["-lssl", "-lcrypto"]);
        }
        link.args(["-lm", "-ldl", "-lrt", "-lutil", "-lpthread"]);
    }
    let status = link.status().map_err(|e| format!("cannot run host linker cc: {e}"))?;
    if !status.success() {
        return Err("link failed".into());
    }
    Ok((shape, keys.len(), reset))
}

static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
extern "C" fn stop(_: i32) {
    STOP.store(true, Ordering::Relaxed);
}
fn supervise(opts: Options) -> Result<u8> {
    unsafe extern "C" {
        fn signal(signum: c_int, handler: extern "C" fn(c_int)) -> usize;
    }
    unsafe {
        signal(2, stop);
        signal(15, stop);
    }
    let temp = tempfile::Builder::new().prefix("gale-dev-").tempdir().map_err(|e| e.to_string())?;
    let dir = temp.path();
    let mut watch = Snapshot::new();
    let mut active: Option<Host> = None;
    let mut version = 0;
    while !STOP.load(Ordering::Relaxed) {
        if let Some(h) = active.as_mut()
            && let Some(status) = h.child.try_wait().map_err(|e| e.to_string())?
        {
            return Ok(status.code().unwrap_or(1) as u8);
        }
        if version > 0 && !changed(&watch) {
            thread::sleep(Duration::from_millis(125));
            continue;
        }
        if version > 0 {
            thread::sleep(Duration::from_millis(80));
        }
        version += 1;
        watch.clear();
        let built = candidate(&opts, dir, version, &mut watch, active.as_ref());
        if changed(&watch) {
            let _ = fs::remove_file(dir.join(format!("gen-{version}.so")));
            continue;
        }
        let (shape, slots, reset) = match built {
            Ok(value) => value,
            Err(e) => {
                eprintln!(
                    "dev: {e}; {}",
                    if active.is_some() { "keeping last good generation" } else { "waiting for edits" }
                );
                continue;
            }
        };
        if reset {
            let mut next = Host::spawn(&opts, dir, shape)?;
            if let Err(e) = next.load(version, slots) {
                let _ = fs::remove_file(dir.join(format!("gen-{version}.so")));
                eprintln!("dev: {e}; not replacing active host");
                continue;
            }
            if active.is_some() {
                eprintln!("dev: restart (startup, ABI, or generation budget changed; resetting state)");
                drop(active.take());
            }
            next.send("start")?;
            eprintln!("dev: started pid={} generation={version} slots={slots}", next.child.id());
            active = Some(next);
        } else if let Some(h) = active.as_mut() {
            match h.load(version, slots) {
                Ok(()) => eprintln!("dev: hot reload pid={} generation={version}", h.child.id()),
                Err(e) => eprintln!("dev: {e}; keeping last good generation"),
            }
        }
        // Mappings survive unlink. No shared cache or reusable library path.
        let _ = fs::remove_file(dir.join(format!("gen-{version}.so")));
    }
    Ok(0)
}
