use check::typed::ExprKind;
use std::{fs, path::Path};

#[test]
fn package_constants_follow_the_importing_file() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("package_constants");
    fs::create_dir_all(root.join("dep/src")).unwrap();
    fs::write(
        root.join("gale.toml"),
        "[package]\nname = 'app'\nversion = '1.2.3-rc.1+build'\n[dependencies.dep]\npath = 'dep'",
    )
    .unwrap();
    fs::write(root.join("dep/gale.toml"), "[package]\nname = 'lib'\nversion = '2.0.0'\nkind = 'lib'").unwrap();
    let load = |path: &Path| {
        let imports = r#"import { packageName, packageVersion } from "std/package""#;
        match path.file_name()?.to_str()? {
            "main.gl" => Some(format!(
                "{imports}\nimport {{ dep }} from \"pkg/dep\"\nimport {{ local }} from \"./package\"\nconst app = packageVersion"
            )),
            "package.gl" => Some(format!("{imports}\nexport const local = packageName")),
            "lib.gl" => Some(format!("{imports}\nexport const dep = packageName")),
            _ => None,
        }
    };
    let p = check::check_object(&root.join("main.gl"), &load, true);
    assert!(!p.has_errors(), "{:?}", p.diagnostics);
    assert_eq!(p.consts.len(), 7);
    for (name, want) in [("app", "1.2.3-rc.1+build"), ("local", "app"), ("dep", "lib")] {
        let c = p.consts.iter().find(|c| c.name == name).unwrap();
        let ExprKind::Const(id) = c.value.kind else { panic!() };
        assert!(matches!(&p.const_value(id).kind, ExprKind::Str(s) if s == want));
    }
}

#[test]
fn only_package_imports_require_a_valid_manifest() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("invalid_package");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("gale.toml"), "[package]\nname = 'app'\nversion = '01.2.3'").unwrap();
    let check = |src: &str| check::check_object(&root.join("main.gl"), &|_| Some(src.into()), true);
    assert!(!check("const n = 1").has_errors());
    let p = check(r#"import { packageVersion } from "std/package""#);
    assert!(p.diagnostics.iter().any(|d| d.diag.message.contains("invalid package version")));
}
