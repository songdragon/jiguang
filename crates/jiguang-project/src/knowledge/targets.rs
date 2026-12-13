//! Resolve tests from Cargo entry points and actual module declarations.
//! A file name alone cannot decide between a library, binary and integration test.
use super::{Knowledge, Symbol};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Target {
    pub kind: String,
    pub name: String,
    pub file: String,
}
fn safe(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
}
pub(super) fn manifest(file: &str, table: &toml::Table) -> Vec<Target> {
    let Some(package) = table.get("package") else {
        return vec![];
    };
    let Some(name) = package
        .get("name")
        .and_then(|n| n.as_str())
        .filter(|n| safe(n))
    else {
        return vec![];
    };
    let root = Path::new(file).parent().unwrap_or(Path::new(""));
    let mut result = vec![];
    for kind in ["lib", "bin", "test"] {
        let configs: Vec<_> = match table.get(kind) {
            Some(v) if kind == "lib" => vec![v],
            Some(v) => v.as_array().into_iter().flatten().collect(),
            None => vec![],
        };
        for config in configs {
            let label = config.get("name").and_then(|s| s.as_str()).unwrap_or(name);
            let path = config
                .get("path")
                .and_then(|v| v.as_str())
                .map(String::from)
                .unwrap_or_else(|| default_path(kind, label, name));
            add_target(&mut result, root, kind, label, &path, Some(config));
        }
        if package
            .get(if kind == "lib" { "autolib" } else { "autobins" })
            .and_then(|v| v.as_bool())
            != Some(false)
            && !table.contains_key(kind)
            && kind != "test"
        {
            add_target(
                &mut result,
                root,
                kind,
                name,
                &default_path(kind, name, name),
                None,
            );
        }
    }
    result
}
fn default_path(kind: &str, label: &str, name: &str) -> String {
    match kind {
        "lib" => "src/lib.rs".into(),
        "bin" if label == name => "src/main.rs".into(),
        "bin" => format!("src/bin/{label}.rs"),
        _ => format!("tests/{label}.rs"),
    }
}
fn add_target(
    result: &mut Vec<Target>,
    root: &Path,
    kind: &str,
    label: &str,
    path: &str,
    config: Option<&toml::Value>,
) {
    if !safe(label) || crate::catalog::validate_path(path).is_err() {
        return;
    }
    let disabled = config.and_then(|v| v.get("required-features")).is_some()
        || ["test", "harness"]
            .iter()
            .any(|k| config.and_then(|v| v.get(*k)).and_then(|v| v.as_bool()) == Some(false));
    result.push(Target {
        kind: if disabled { "disabled" } else { kind }.into(),
        name: label.into(),
        file: root.join(path).to_string_lossy().into_owned(),
    });
}
pub(super) struct Test<'a> {
    pub file: &'a str,
    pub package: &'a str,
    pub symbol: &'a Symbol,
    pub name: String,
    pub conditions: Vec<String>,
    pub target: Target,
    unavailable: bool,
}
impl Test<'_> {
    pub fn argv(&self) -> Vec<String> {
        let mut argv = vec!["cargo", "test", "--locked", "--offline", "-p", self.package];
        argv.push(match self.target.kind.as_str() {
            "bin" => "--bin",
            "test" => "--test",
            _ => "--lib",
        });
        if self.target.kind != "lib" {
            argv.push(&self.target.name)
        }
        argv.extend([&self.name, "--", "--exact"]);
        argv.into_iter().map(String::from).collect()
    }
    // Only the two independent offline/lock flags may commute. Preserve the
    // exact registered argv when executing or extending a behavior.
    pub fn registered(&self, b: &crate::Behavior) -> bool {
        if b.cargo_test.as_ref() != Some(&self.name) {
            return false;
        }
        let mut argv = self.argv();
        if b.argv == argv {
            return true;
        }
        argv.swap(2, 3);
        b.argv == argv
    }

    // Legacy catalogs may omit package/target flags. Respect any explicit ones.
    pub fn matches(&self, argv: &[String]) -> bool {
        let flags = argv.split(|a| a == "--").next().unwrap_or_default();
        for pair in flags.windows(2) {
            let value = pair[1].as_str();
            match pair[0].as_str() {
                "-p" | "--package" if value != self.package => return false,
                "--lib" if self.target.kind != "lib" => return false,
                "--bin" if self.target.kind != "bin" || self.target.name != value => return false,
                "--test" if self.target.kind != "test" || self.target.name != value => {
                    return false;
                }
                _ => {}
            }
        }
        true
    }
    pub fn unavailable(&self) -> bool {
        self.unavailable
    }
}

// Absence of a known configuration is not evidence that a test will run.
// Keep indeterminate targets in the report, but do not propose an argv.
fn enabled(condition: &str) -> bool {
    let Ok(syn::Meta::List(cfg)) = syn::parse_str::<syn::Meta>(condition) else {
        return false;
    };
    cfg.path.is_ident("cfg")
        && cfg
            .parse_args::<syn::Meta>()
            .ok()
            .and_then(|m| predicate(&m))
            == Some(true)
}
fn predicate(meta: &syn::Meta) -> Option<bool> {
    let name = meta.path().get_ident()?.to_string();
    match meta {
        syn::Meta::Path(_) => match name.as_str() {
            "test" => Some(true),
            "unix" => Some(cfg!(unix)),
            "windows" => Some(cfg!(windows)),
            _ => None,
        },
        syn::Meta::NameValue(v) => {
            let syn::Expr::Lit(l) = &v.value else {
                return None;
            };
            let syn::Lit::Str(value) = &l.lit else {
                return None;
            };
            let actual = match name.as_str() {
                "target_os" => std::env::consts::OS,
                "target_arch" => std::env::consts::ARCH,
                "target_family" => std::env::consts::FAMILY,
                _ => return None,
            };
            Some(value.value() == actual)
        }
        syn::Meta::List(l) => {
            let items = l
                .parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )
                .ok()?;
            let values = items.iter().map(predicate).collect::<Option<Vec<_>>>()?;
            match name.as_str() {
                "all" => Some(values.iter().all(|b| *b)),
                "any" => Some(values.iter().any(|b| *b)),
                "not" if values.len() == 1 => Some(!values[0]),
                _ => None,
            }
        }
    }
}
impl Knowledge {
    pub(super) fn tests(&self) -> Vec<Test<'_>> {
        let mut found = vec![];
        for (path, manifest) in &self.files {
            let Some(package) = manifest.package.as_deref().filter(|n| safe(n)) else {
                continue;
            };
            let mut targets = manifest.targets.clone();
            let root = Path::new(path).parent().unwrap_or(Path::new(""));
            for kind in ["test", "bin"] {
                if manifest.disabled_auto.contains(kind) {
                    continue;
                }
                let dir = root.join(if kind == "test" { "tests" } else { "src/bin" });
                for file in self.files.keys().filter(|f| f.ends_with(".rs")) {
                    let Ok(local) = Path::new(file).strip_prefix(&dir) else {
                        continue;
                    };
                    if let Some(label) = auto_name(local)
                        && safe(label)
                        && !targets
                            .iter()
                            .any(|t| t.file == *file || t.kind == kind && t.name == label)
                    {
                        targets.push(Target {
                            kind: kind.into(),
                            name: label.into(),
                            file: file.clone(),
                        });
                    }
                }
            }
            for target in targets.into_iter().filter(|t| t.kind != "disabled") {
                self.collect_tests(package, &target, &mut found);
            }
        }
        found
    }
    fn collect_tests<'a>(&'a self, package: &'a str, target: &Target, found: &mut Vec<Test<'a>>) {
        let mut pending = vec![(target.file.clone(), String::new(), Vec::<String>::new())];
        let mut seen = BTreeSet::new();
        while let Some((path, prefix, cfg)) = pending.pop() {
            let Some((file, facts)) = self.files.get_key_value(&path) else {
                continue;
            };
            if !seen.insert(file) {
                continue;
            }
            for symbol in facts.symbols.iter().filter(|s| s.kind == "test") {
                let mut conditions = cfg.clone();
                conditions.extend(symbol.conditions.iter().cloned());
                found.push(Test {
                    file,
                    package,
                    symbol,
                    name: format!("{prefix}{}", symbol.qualified),
                    unavailable: conditions.iter().any(|c| !enabled(c)),
                    conditions,
                    target: target.clone(),
                });
            }
            for module in &facts.modules {
                if let Some(child) = self.child(file, module, prefix.is_empty()) {
                    let mut conditions = cfg.clone();
                    conditions.extend(module.conditions.iter().cloned());
                    pending.push((child, format!("{prefix}{}::", module.name), conditions));
                }
            }
        }
    }
    fn child(&self, file: &str, module: &super::rust::Module, root: bool) -> Option<String> {
        let source = Path::new(file);
        let dir = source.parent()?;
        if let Some(path) = &module.path {
            crate::catalog::validate_path(path).ok()?;
            return Some(dir.join(path).to_str()?.to_owned());
        }
        let base = if root || source.ends_with("mod.rs") {
            dir.to_owned()
        } else {
            source.with_extension("")
        };
        let path = base.join(module.name.replace("::", "/"));
        let mut options = [path.with_extension("rs"), path.join("mod.rs")]
            .into_iter()
            .filter(|p| self.files.contains_key(p.to_str().unwrap_or("")));
        let first = options.next()?;
        options
            .next()
            .is_none()
            .then(|| first.to_string_lossy().into_owned())
    }
}
fn auto_name(path: &Path) -> Option<&str> {
    match path.components().count() {
        1 => path.file_stem()?.to_str(),
        2 if path.ends_with("main.rs") => path.parent()?.file_name()?.to_str(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_or_disabled_configurations_do_not_become_executable_suggestions() {
        assert!(enabled("cfg(all(test,not(any())))"));
        assert!(!enabled("ignore"));
        assert!(!enabled("cfg(any())"));
        assert!(!enabled("cfg(feature=\"paid\")"));
        assert!(!enabled("cfg(target_os=\"unavailable\")"));
        assert!(enabled(&format!(
            "cfg(target_os=\"{}\")",
            std::env::consts::OS
        )));
    }
    #[test]
    fn explicit_manifests_cannot_add_out_of_tree_or_flag_like_targets() {
        let data = r#"[package]
name="suite"
autolib=false
autobins=false
[[bin]]
name="outside"
path="../private.rs"
[[test]]
name="--list"
path="test.rs"
[[test]]
name="safe"
path="cases/safe.rs"
"#
        .parse()
        .unwrap();
        let t = manifest("repo/Cargo.toml", &data);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].file, "repo/cases/safe.rs");
        let round: Target = serde_json::from_slice(&serde_json::to_vec(&t[0]).unwrap()).unwrap();
        assert_eq!(round, t[0]);
    }
}
