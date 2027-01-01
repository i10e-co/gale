//! Owned, project-scoped local capture. Child output is never parsed as telemetry.
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, OpenOptions},
    io::{self, Read},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        io::AsRawFd,
        net::UnixDatagram,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_EVENTS: usize = 4096;
const MAX_BYTES: u64 = 12 * 1024 * 1024;
fn invalid() -> io::Error {
    io::ErrorKind::InvalidInput.into()
}
fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}
pub(crate) fn hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) && s.bytes().any(|b| b != b'0')
}
fn label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._/".contains(&b))
        && !s.starts_with('/')
        && !s.contains("..")
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Signal {
    pub kind: String,
    pub service: String,
    pub name: String,
    pub trace: String,
    pub span: String,
    pub parent: String,
    pub failed: bool,
    #[serde(default)]
    pub time_unix_ms: u64,
    pub duration_ns: u64,
    pub source: String,
    pub line: u32,
    pub code: String,
    #[serde(default)]
    pub value: i64,
    #[serde(default)]
    pub causes: Vec<String>,
    #[serde(default)]
    pub request: String,
    #[serde(default)]
    pub level: u8,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub link: String,
}
#[derive(Deserialize)]
struct LogEnvelope {
    service: String,
    parent: String,
    log: Log,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Log {
    trace: String,
    span: String,
    name: String,
    time_unix_ms: u64,
    level: u8,
    request: String,
    diagnostic: Option<Diagnostic>,
}
#[derive(Default, Deserialize)]
struct Diagnostic {
    code: String,
    causes: Vec<String>,
    source: String,
    line: u32,
}

impl Signal {
    // Project structured logs onto the capture policy before buffering. Never
    // store the incoming JSON, arbitrary fields, messages or exception text.
    fn decode(line: &[u8]) -> Option<Self> {
        if let Ok(signal) = serde_json::from_slice(line) {
            return Some(signal);
        }
        let LogEnvelope { service, parent, log } = serde_json::from_slice(line).ok()?;
        let failed = log.diagnostic.is_some() || log.level == 3;
        let d = log.diagnostic.unwrap_or_default();
        Some(Self {
            service,
            parent,
            trace: log.trace,
            span: log.span,
            name: log.name,
            kind: "log".into(),
            failed,
            time_unix_ms: log.time_unix_ms,
            level: log.level,
            request: log.request,
            code: d.code,
            causes: d.causes,
            source: d.source,
            line: d.line,
            duration_ns: 0,
            value: 0,
            role: String::new(),
            link: String::new(),
        })
    }
    fn valid(&self) -> bool {
        matches!(self.kind.as_str(), "span" | "log" | "counter" | "gauge" | "histogram")
            && (self.kind != "counter" || self.value >= 0)
            && self.causes.len() <= 8
            && self.causes.iter().all(|s| label(s))
            && self.level <= 3
            && (self.request.is_empty() || label(&self.request))
            && matches!(self.role.as_str(), "" | "internal" | "server" | "client" | "producer" | "consumer")
            && (self.link.is_empty()
                || matches!(self.link.split('-').collect::<Vec<_>>().as_slice(), ["00",trace,span,"00"|"01"] if hex(trace,32)&&hex(span,16)))
            && label(&self.name)
            && label(&self.service)
            && hex(&self.trace, 32)
            && hex(&self.span, 16)
            && (self.parent.is_empty() || hex(&self.parent, 16))
            && (self.source.is_empty() || label(&self.source))
            && (self.code.is_empty() || label(&self.code))
    }
}
#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub sequence: usize,
    pub received_ms: u64,
    pub signal: Signal,
}
#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub version: u8,
    pub id: String,
    pub pid: u32,
    #[serde(default)]
    pub recorder_version: String,
    #[serde(default)]
    pub source: Option<SourceRevision>,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    pub exit_code: Option<i32>,
    pub state: String,
    pub dropped: usize,
    pub events: Vec<Event>,
}
#[derive(Serialize, Deserialize, Debug)]
pub struct SourceRevision {
    pub repository: String,
    pub revision: String,
}
impl SourceRevision {
    pub fn valid(&self) -> bool {
        let mut parts = self.repository.split('/');
        parts.clone().count() == 2 && parts.all(|p| p != "." && label(p)) && hex(&self.revision, 40)
    }
}
impl Session {
    fn append(&mut self, line: &[u8]) {
        if self.events.len() < MAX_EVENTS
            && let Some(signal) = Signal::decode(line)
            && signal.valid()
            && (!matches!(signal.kind.as_str(), "gauge" | "counter" | "histogram") || self.accept_metric(&signal))
        {
            self.events.push(Event { sequence: self.events.len() + 1, received_ms: now(), signal });
        } else {
            self.dropped += 1
        }
    }
    fn accept_metric(&self, signal: &Signal) -> bool {
        let mut series = std::collections::BTreeSet::new();
        for e in &self.events {
            let s = &e.signal;
            if matches!(s.kind.as_str(), "gauge" | "counter" | "histogram") {
                if s.name == signal.name && s.service == signal.service {
                    return s.kind == signal.kind;
                }
                series.insert((&s.service, &s.name));
            }
        }
        series.len() < 128
    }
    fn save(&self, dir: &Path) -> io::Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut tmp, self)?;
        tmp.persist(dir.join(&self.id))?;
        Ok(())
    }
    pub fn export(&self, path: &Path) -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or_else(invalid)?)?;
        serde_json::to_writer(&mut file, self)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(path)?;
        Ok(())
    }
    pub fn read(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.len() > MAX_BYTES
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o077 != 0
        {
            return Err(denied());
        }
        let session: Self = serde_json::from_reader(file.take(MAX_BYTES))?;
        if session.version != 1
            || !hex(&session.id, 32)
            || session.source.as_ref().is_some_and(|s| !s.valid())
            || session.events.len() > MAX_EVENTS
            || (!session.recorder_version.is_empty() && !label(&session.recorder_version))
            || !matches!(session.state.as_str(), "recording" | "ended" | "timeout" | "stopped" | "interrupted")
            || session.events.iter().enumerate().any(|(i, e)| e.sequence != i + 1 || !e.signal.valid())
        {
            return Err(invalid());
        }
        Ok(session)
    }
}
fn directory(create: bool) -> io::Result<PathBuf> {
    let mut dir = env::current_dir()?;
    for component in [".gale", "traces"] {
        dir.push(component);
        if create {
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        let meta = dir.symlink_metadata()?;
        if !meta.is_dir()
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & (if component == "traces" { 0o077 } else { 0o022 }) != 0
        {
            return Err(denied());
        }
    }
    Ok(dir)
}
pub fn get(id: &str) -> io::Result<Session> {
    if !hex(id, 32) {
        return Err(invalid());
    }
    let dir = directory(false)?;
    let mut s = Session::read(&dir.join(id))?;
    if s.id != id {
        return Err(denied());
    }
    if s.state == "recording" {
        // The recorder alone holds a lease across atomic snapshot replacements.
        // A crash releases the lock even if it cannot finalize the file.
        let lease = dir.join(format!("{id}.lease"));
        let active = match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(lease) {
            Ok(file) if file.metadata()?.is_file() => match file.try_lock() {
                Ok(()) => false,
                Err(std::fs::TryLockError::WouldBlock) => true,
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            _ => return Err(denied()),
        };
        if !active {
            // The recorder might have finalized after the first read.
            s = Session::read(&dir.join(id))?;
            if s.id != id {
                return Err(denied());
            }
            if s.state == "recording" {
                s.state = "interrupted".into();
            }
        }
    }
    Ok(s)
}

/// Only explicit retention requests may remove completed project recordings.
/// Never follow links, delete unknown entries or prune a running session.
pub fn prune(keep: usize, days: u64, apply: bool) -> io::Result<Vec<String>> {
    let dir = directory(false)?;
    let cutoff = now().saturating_sub(days.checked_mul(86_400_000).ok_or_else(invalid)?);
    let mut completed = vec![];
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().filter(|n| hex(n, 32)) else { continue };
        if !entry.file_type()?.is_file() {
            continue;
        }
        let session = get(id)?;
        if session.state != "recording" {
            completed.push((session.ended_ms.unwrap_or(session.started_ms), session.id));
        }
    }
    completed.sort_unstable_by(|a, b| b.cmp(a));
    let expired: Vec<_> = completed
        .into_iter()
        .enumerate()
        .filter(|(index, (time, _))| *index >= keep || *time < cutoff)
        .map(|(_, (_, id))| id)
        .collect();
    if apply {
        for id in &expired {
            fs::remove_file(dir.join(id))?;
            for suffix in ["lease", "stop"] {
                let path = dir.join(format!("{id}.{suffix}"));
                if path
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() == 0 && m.uid() == unsafe { libc::geteuid() })
                {
                    fs::remove_file(path)?;
                }
            }
        }
    }
    Ok(expired)
}
pub fn stop(id: &str) -> io::Result<()> {
    let s = get(id)?;
    if s.state != "recording" {
        return Err(invalid());
    }
    OpenOptions::new().create_new(true).write(true).mode(0o600).open(directory(false)?.join(format!("{id}.stop")))?;
    Ok(())
}
pub struct Start {
    pub executable: PathBuf,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub timeout: Duration,
    pub source: Option<SourceRevision>,
}

/// Permission must be granted by the host, never by data in a request.
pub fn start(
    request: Start,
    allow_execution: bool,
    started: impl FnOnce(&Session) -> io::Result<()>,
) -> io::Result<Session> {
    if !allow_execution {
        return Err(denied());
    }
    if request.source.as_ref().is_some_and(|s| !s.valid())
        || request.timeout.is_zero()
        || request.timeout > Duration::from_secs(86400)
    {
        return Err(invalid());
    }
    let recorder_version = check::reference::compiler_version().map_err(io::Error::other)?;
    let dir = directory(true)?;
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| io::ErrorKind::Other)?;
    let id = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let stop = dir.join(format!("{id}.stop"));
    let lease = OpenOptions::new().create_new(true).write(true).mode(0o600).open(dir.join(format!("{id}.lease")))?;
    lease.try_lock().map_err(io::Error::from)?;
    let _lease_path = tempfile::TempPath::try_from_path(dir.join(format!("{id}.lease")))?;
    let (rx, tx) = UnixDatagram::pair()?;
    rx.set_nonblocking(true)?;
    tx.set_nonblocking(true)?;
    // Ask for burst capacity, but tolerate a lower kernel ceiling. Readiness
    // wakes us immediately even when the sender only produces a single event.
    let size: libc::c_int = 256 * 1024;
    unsafe {
        libc::setsockopt(
            rx.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            std::ptr::addr_of!(size).cast(),
            std::mem::size_of_val(&size) as libc::socklen_t,
        );
    }
    let mut ready = libc::pollfd { fd: rx.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    let fd = tx.as_raw_fd();
    let mut cmd = Command::new(request.executable);
    cmd.args(request.argv)
        .current_dir(request.cwd)
        .env("GALE_CAPTURE_FD", fd.to_string())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    // Only the child inherits this endpoint; never clear CLOEXEC in the parent.
    unsafe {
        cmd.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::dup2(2, 1) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    // Keep the peer alive while draining: Darwin reports ECONNRESET when its last handle closes.
    let _peer = tx;
    let mut session = Session {
        version: 1,
        id,
        pid: child.id(),
        recorder_version,
        source: request.source,
        started_ms: now(),
        ended_ms: None,
        exit_code: None,
        state: "recording".into(),
        dropped: 0,
        events: vec![],
    };
    session.save(&dir)?;
    started(&session)?;
    let start = Instant::now();
    let mut last_save = start;
    let mut buf = [0; 2049];
    let mut exited: Option<ExitStatus> = None;
    loop {
        let mut drained = false;
        for _ in 0..256 {
            match rx.recv(&mut buf) {
                Ok(n) if n <= 2048 => session.append(&buf[..n]),
                Ok(_) => session.dropped += 1,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    drained = true;
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        if exited.is_some() && drained {
            session.state = "ended".into();
            break;
        }
        if exited.is_none() {
            exited = child.try_wait()?;
        }
        if stop.exists() {
            session.state = "stopped".into();
            fs::remove_file(&stop)?;
            break;
        }
        if start.elapsed() >= request.timeout {
            session.state = "timeout".into();
            break;
        }
        if last_save.elapsed() >= Duration::from_millis(250) {
            session.save(&dir)?;
            last_save = Instant::now()
        }
        if drained && exited.is_none() && unsafe { libc::poll(&mut ready, 1, 5) } < 0 {
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
    }
    session.ended_ms = Some(now());
    session.exit_code = exited.and_then(|e| e.code());
    session.save(&dir)?;
    Ok(session)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary<'a> {
    pub session: &'a str,
    pub trace: &'a str,
    pub failed: bool,
    pub incomplete: bool,
    pub spans: usize,
    pub missing_parents: Vec<&'a str>,
}
impl Session {
    pub fn list(&self) -> Vec<Summary<'_>> {
        use std::collections::{BTreeMap, BTreeSet};
        let mut groups = BTreeMap::<&str, Vec<&Signal>>::new();
        for event in &self.events {
            groups.entry(&event.signal.trace).or_default().push(&event.signal);
        }
        groups
            .into_iter()
            .map(|(trace, signals)| {
                let spans: BTreeSet<_> = signals.iter().filter(|s| s.kind == "span").map(|s| &s.span).collect();
                let missing_parents: BTreeSet<_> = signals
                    .iter()
                    .filter(|s| !s.parent.is_empty() && !spans.contains(&s.parent))
                    .map(|s| s.parent.as_str())
                    .collect();
                let incomplete = self.state != "ended"
                    || self.dropped > 0
                    || spans.len() != signals.iter().filter(|s| s.kind == "span").count()
                    || !signals.iter().any(|s| s.kind == "span" && s.parent.is_empty())
                    || signals
                        .iter()
                        .any(|s| !spans.contains(&s.span) || (!s.parent.is_empty() && !spans.contains(&s.parent)));
                Summary {
                    session: &self.id,
                    trace,
                    failed: signals.iter().any(|s| s.failed),
                    incomplete,
                    spans: spans.len(),
                    missing_parents: missing_parents.into_iter().collect(),
                }
            })
            .collect()
    }
}
