//! Source packages use explicit local dependencies. A manifest is data, never
//! an install hook. Resolution is relative to the importing package, not cwd.
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};

#[derive(Deserialize, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Bin,
    Lib,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub kind: Kind,
    pub entry: Option<PathBuf>,
    pub description: Option<String>,
    pub license: Option<String>,
}
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    pub path: PathBuf,
    pub version: Option<String>,
}
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Project {
    #[serde(skip)]
    pub root: PathBuf,
    pub package: Package,
    #[serde(default)]
    pub dependencies: BTreeMap<String, Dependency>,
    #[serde(default, deserialize_with = "task_commands")]
    pub tasks: BTreeMap<String, Vec<String>>,
}

// Match the two forms accepted by glc when resolving a pkg/ import. Neither
// the compiler nor the editor executes tasks while reading a manifest.
fn task_commands<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, Vec<String>>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Task {
        Line(String),
        Args(Vec<String>),
    }
    let tasks = BTreeMap::<String, Task>::deserialize(deserializer)?;
    Ok(tasks
        .into_iter()
        .map(|(name, task)| {
            let words = match task {
                Task::Line(line) => {
                    line.split([' ', '\t', '\r', '\n']).filter(|word| !word.is_empty()).map(str::to_owned).collect()
                }
                Task::Args(words) => words,
            };
            (name, words)
        })
        .collect())
}

pub fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

impl Project {
    pub fn find(dir: &Path) -> Result<Self, String> {
        let dir = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
        let root = dir
            .ancestors()
            .find(|p| p.join("gale.toml").is_file())
            .ok_or_else(|| format!("no gale.toml in {} or its parents; run `glc init`", dir.display()))?;
        Self::load(root)
    }
    pub fn load(root: &Path) -> Result<Self, String> {
        let root = root.canonicalize().map_err(|e| format!("{}: {e}", root.display()))?;
        let path = root.join("gale.toml");
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut project: Self = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        project.root = root;
        project.validate().map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(project)
    }
    fn validate(&self) -> Result<(), String> {
        if !valid_name(&self.package.name) {
            return Err(
                "invalid package name; use ASCII letters, digits, '-' or '_', starting with a letter or digit".into()
            );
        }
        semver::Version::parse(&self.package.version).map_err(|e| format!("invalid package version: {e}"))?;
        if let Some(path) = &self.package.entry
            && (!path.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
                || path.extension().is_none_or(|e| e != "gl"))
        {
            return Err("package.entry must be a relative .gl path inside the package".into());
        }
        for (name, dep) in &self.dependencies {
            if !valid_name(name) || dep.path.is_absolute() || dep.path.as_os_str().is_empty() {
                return Err(format!("invalid dependency `{name}`: expected a package name and relative path"));
            }
        }
        for (k, cmd) in &self.tasks {
            if !valid_name(k) || cmd.first().is_none_or(|s| s.is_empty()) {
                return Err(format!("task `{k}` needs a name and non-empty command"));
            }
        }
        Ok(())
    }
    pub fn entry(&self) -> PathBuf {
        match &self.package.entry {
            Some(path) => self.root.join(path),
            None => self.root.join(if self.package.kind == Kind::Lib { "src/lib.gl" } else { "src/main.gl" }),
        }
    }
    pub fn dependency(&self, name: &str) -> Result<Self, String> {
        let spec = self.dependencies.get(name).ok_or_else(|| {
            format!(
                "undeclared dependency `{name}`; add it to [dependencies] in {}",
                self.root.join("gale.toml").display()
            )
        })?;
        let found = Self::load(&self.root.join(&spec.path))?;
        if found.package.kind != Kind::Lib {
            return Err(format!("dependency `{name}` is not a library package"));
        }
        if let Some(v) = &spec.version {
            let req =
                semver::VersionReq::parse(v).map_err(|e| format!("invalid version requirement for `{name}`: {e}"))?;
            if !req.matches(&semver::Version::parse(&found.package.version).unwrap()) {
                return Err(format!("dependency `{name}` needs {req}, found {}", found.package.version));
            }
        }
        Ok(found)
    }
}
