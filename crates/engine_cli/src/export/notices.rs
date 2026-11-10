//! `THIRD_PARTY_NOTICES` and the licence allowlist, from `cargo metadata` of the Android build.
//!
//! The graph, the check and the text are pure functions of the metadata JSON, so the unit
//! tests run on recorded metadata. Licence texts are kept in-tree (`data/licenses/`): 19
//! crates of the Android graph ship no licence file, and nothing is downloaded.
use super::modules::LicenseFile;
use crate::CliError;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

/// The allowlist, the same list `deny.toml` carries.
pub(crate) const ALLOWED: [&str; 12] = [
    "MIT",
    "Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "0BSD",
    "Unlicense",
    "Unicode-3.0",
    "BSL-1.0",
    "CC0-1.0",
];
/// MPL-2.0 is file-level copyleft; only these crates (the symphonia decoders) may use it.
pub(crate) const MPL_CRATES: [&str; 5] = [
    "symphonia",
    "symphonia-core",
    "symphonia-bundle-mp3",
    "symphonia-codec-aac",
    "symphonia-metadata",
];
/// Where the standard licence texts and the template runtime list live, under the SDK:
/// `<sdk>/crates/engine_cli/data/licenses/<SPDX id>.txt`. They are read at export time like the
/// Android template, so the CLI binary does not embed them.
pub(crate) fn licence_dir(sdk: &Path) -> PathBuf {
    sdk.join("crates/engine_cli/data/licenses")
}

fn text_of(dir: &Path, name: &str) -> Result<String, CliError> {
    std::fs::read_to_string(dir.join(format!("{name}.txt"))).map_err(|e| {
        CliError::new(
            "licence_text_missing",
            format!("Missing licence text {name}: {e}"),
            json!({"dir":dir,"name":name}),
        )
    })
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Package {
    pub name: String,
    pub version: String,
    pub license: Option<String>,
    pub authors: Vec<String>,
    pub repository: Option<String>,
    pub dir: PathBuf,
}

/// Where the walk of the resolve graph starts.
pub(crate) enum Start<'a> {
    /// The root package of a wrapper manifest (`independent` projects).
    Root,
    /// The named first-party package of the SDK workspace (`-p engine_android`).
    Package(&'a str),
}

fn string(value: &Value) -> Option<String> {
    value.as_str().map(String::from)
}

/// The third-party packages reachable over `normal` and `build` edges. First party is a path
/// package (no `source`) outside `<sdk>/crates/vendor`; it carries no notice and no licence check.
pub(crate) fn third_party(
    metadata: &Value,
    sdk: &Path,
    start: Start,
) -> Result<Vec<Package>, CliError> {
    let broken = |what: &str| {
        CliError::new(
            "licence_metadata",
            format!("cargo metadata output {what}"),
            json!({}),
        )
    };
    let packages: BTreeMap<&str, &Value> = metadata["packages"]
        .as_array()
        .ok_or_else(|| broken("has no packages"))?
        .iter()
        .filter_map(|p| Some((p["id"].as_str()?, p)))
        .collect();
    let nodes: BTreeMap<&str, &Value> = metadata["resolve"]["nodes"]
        .as_array()
        .ok_or_else(|| broken("has no resolve graph"))?
        .iter()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    let first = match start {
        Start::Root => metadata["resolve"]["root"].as_str(),
        Start::Package(name) => packages
            .iter()
            .find(|(_, p)| p["name"] == name && p["source"].is_null())
            .map(|(id, _)| *id),
    }
    .ok_or_else(|| broken("does not contain the build's root package"))?;
    let mut seen = BTreeSet::from([first]);
    let mut queue = vec![first];
    while let Some(id) = queue.pop() {
        for dep in nodes
            .get(id)
            .and_then(|n| n["deps"].as_array())
            .into_iter()
            .flatten()
        {
            let kinds = dep["dep_kinds"].as_array();
            let wanted = kinds.is_none_or(|k| {
                k.is_empty()
                    || k.iter()
                        .any(|d| d["kind"].is_null() || d["kind"] == "build")
            });
            if let (true, Some(pkg)) = (wanted, dep["pkg"].as_str())
                && seen.insert(pkg)
            {
                queue.push(pkg);
            }
        }
    }
    let vendor = sdk.join("crates/vendor");
    let mut found = Vec::new();
    for id in seen {
        let p = packages.get(id).ok_or_else(|| broken("misses a package"))?;
        let manifest = Path::new(p["manifest_path"].as_str().unwrap_or_default());
        if p["source"].is_null() && !manifest.starts_with(&vendor) {
            continue;
        }
        found.push(Package {
            name: string(&p["name"]).unwrap_or_default(),
            version: string(&p["version"]).unwrap_or_default(),
            license: string(&p["license"]).filter(|l| !l.trim().is_empty()),
            authors: p["authors"]
                .as_array()
                .map(|a| a.iter().filter_map(string).collect())
                .unwrap_or_default(),
            repository: string(&p["repository"]),
            dir: manifest.parent().unwrap_or(Path::new("")).into(),
        });
    }
    found.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    Ok(found)
}

// ---- SPDX expressions ----

fn tokens(expression: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    for c in expression.chars() {
        if c.is_whitespace() || matches!(c, '(' | ')' | '/') {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            if !c.is_whitespace() {
                out.push(c.to_string());
            }
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

struct Parser<'a> {
    tokens: Vec<String>,
    at: usize,
    mpl: bool,
    seen: &'a mut BTreeSet<String>,
}

/// `Some(ids)` is a way to satisfy the expression using only allowed ids.
type Outcome = Option<BTreeSet<String>>;

impl Parser<'_> {
    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.at).map(String::as_str)
    }
    fn or(&mut self) -> Result<Outcome, String> {
        let mut best = self.and()?;
        while matches!(self.peek(), Some("OR" | "/")) {
            self.at += 1;
            let next = self.and()?;
            best = best.or(next);
        }
        Ok(best)
    }
    fn and(&mut self) -> Result<Outcome, String> {
        let mut all = self.atom()?;
        while self.peek() == Some("AND") {
            self.at += 1;
            let next = self.atom()?;
            all = match (all, next) {
                (Some(mut a), Some(b)) => {
                    a.extend(b);
                    Some(a)
                }
                _ => None,
            };
        }
        Ok(all)
    }
    fn atom(&mut self) -> Result<Outcome, String> {
        let token = self.peek().ok_or("unexpected end")?.to_string();
        self.at += 1;
        if token == "(" {
            let inner = self.or()?;
            if self.peek() != Some(")") {
                return Err("missing )".into());
            }
            self.at += 1;
            return Ok(inner);
        }
        if matches!(token.as_str(), ")" | "AND" | "OR" | "WITH" | "/") {
            return Err(format!("unexpected {token}"));
        }
        let mut id = token;
        if self.peek() == Some("WITH") {
            self.at += 1;
            id = format!("{id} WITH {}", self.peek().ok_or("missing exception")?);
            self.at += 1;
        }
        self.seen.insert(id.clone());
        let allowed = ALLOWED.contains(&id.as_str()) || (id == "MPL-2.0" && self.mpl);
        Ok(allowed.then(|| BTreeSet::from([id])))
    }
}

/// The allowed ids that satisfy `expression` for crate `name`, or why it cannot be satisfied.
fn satisfy(expression: &str, name: &str) -> Result<BTreeSet<String>, (String, BTreeSet<String>)> {
    let mut seen = BTreeSet::new();
    let mut parser = Parser {
        tokens: tokens(expression),
        at: 0,
        mpl: MPL_CRATES.contains(&name),
        seen: &mut seen,
    };
    let outcome = parser.or().and_then(|o| {
        if parser.at == parser.tokens.len() {
            Ok(o)
        } else {
            Err("trailing tokens".into())
        }
    });
    match outcome {
        Ok(Some(ids)) => Ok(ids),
        Ok(None) => Err(("no allowed alternative".into(), seen)),
        Err(problem) => Err((problem, seen)),
    }
}

/// `licence_missing` / `licence_denied` for the first package that fails the allowlist.
pub(crate) fn check(packages: &[Package]) -> Result<(), CliError> {
    for package in packages {
        let Some(license) = &package.license else {
            return Err(CliError::new(
                "licence_missing",
                format!("{} {} declares no licence", package.name, package.version),
                json!({"crate":package.name,"version":package.version}),
            ));
        };
        if let Err((reason, ids)) = satisfy(license, &package.name) {
            let copyleft = ids.iter().any(|id| {
                ["GPL", "LGPL", "AGPL"]
                    .iter()
                    .any(|prefix| id.starts_with(prefix))
            });
            return Err(CliError::new(
                "licence_denied",
                format!(
                    "{} {} is licensed {license}: {reason}",
                    package.name, package.version
                ),
                json!({"crate":package.name,"version":package.version,"license":license,"copyleft":copyleft}),
            ));
        }
    }
    Ok(())
}

/// The text of `THIRD_PARTY_NOTICES`: sorted, LF, no timestamps. `files` lists the licence
/// files `(name, text)` a package's directory ships, sorted by name.
pub(crate) fn generate(
    packages: &[Package],
    files: &dyn Fn(&Package) -> Vec<(String, String)>,
    modules: &[LicenseFile],
    texts: &Path,
) -> Result<String, CliError> {
    let mut out = String::from("THIRD_PARTY_NOTICES\n\n");
    let mut standard: BTreeSet<String> = BTreeSet::from(["Apache-2.0".into()]);
    for package in packages {
        out.push_str(&format!("== {} {} ==\n", package.name, package.version));
        let license = package.license.as_deref().unwrap_or_default();
        out.push_str(&format!("License: {license}\n"));
        if !package.authors.is_empty() {
            out.push_str(&format!("Authors: {}\n", package.authors.join(", ")));
        }
        if let Some(repository) = &package.repository {
            out.push_str(&format!("Repository: {repository}\n"));
        }
        let shipped = files(package);
        if shipped.is_empty() {
            if let Ok(ids) = satisfy(license, &package.name) {
                for id in ids {
                    match id.strip_suffix(" WITH LLVM-exception") {
                        Some(base) => {
                            standard.insert(base.to_string());
                            standard.insert("LLVM-exception".into());
                        }
                        None => {
                            standard.insert(id);
                        }
                    }
                }
            }
            out.push_str("(standard licence text below)\n");
        }
        for (name, text) in shipped {
            out.push_str(&format!(
                "\n-- {name} --\n{}\n",
                text.replace("\r\n", "\n").trim_end()
            ));
        }
        out.push('\n');
    }
    out.push_str(&format!(
        "== Android template runtime ==\n{}\n\n",
        text_of(texts, "android-template-runtime")?
            .replace("\r\n", "\n")
            .trim_end()
    ));
    for module in modules {
        out.push_str(&format!(
            "== Module {}: {} ==\n{}\n\n",
            module.module,
            module.path,
            module.text.trim_end()
        ));
    }
    out.push_str("== Standard licence texts ==\n");
    for id in standard {
        out.push_str(&format!(
            "\n-- {id} --\n{}\n",
            text_of(texts, &id)?.replace("\r\n", "\n").trim_end()
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SDK: &str = "/sdk";

    fn sdk_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// A trimmed `cargo metadata` of the SDK route: `engine_android` (first party), registry
    /// crates, the symphonia decoder, a vendored path crate, and a dev-only GPL crate.
    fn sdk_graph() -> Value {
        let package = |name: &str, license: Option<&str>, source: Option<&str>, path: &str| {
            json!({"id":name,"name":name,"version":"1.0.0","license":license,"source":source,
                "authors":["A. Author"],"repository":"https://example.test/".to_string() + name,
                "manifest_path":format!("{path}/{name}/Cargo.toml")})
        };
        let registry = Some("registry+https://github.com/rust-lang/crates.io-index");
        let dep =
            |pkg: &str, kind: Value| json!({"pkg":pkg,"dep_kinds":[{"kind":kind,"target":null}]});
        json!({
            "packages":[
                package("engine_android", None, None, "/sdk/crates"),
                package("engine_core", None, None, "/sdk/crates"),
                package("serde", Some("MIT OR Apache-2.0"), registry, "/reg"),
                package("memchr", Some("MIT/Unlicense"), registry, "/reg"),
                package("unicode-ident", Some("(MIT OR Apache-2.0) AND Unicode-3.0"), registry, "/reg"),
                package("encoding_rs", Some("(Apache-2.0 OR MIT) AND BSD-3-Clause"), registry, "/reg"),
                package("linux-raw", Some("Apache-2.0 WITH LLVM-exception"), registry, "/reg"),
                package("r-efi", Some("MIT OR Apache-2.0 OR LGPL-2.1-or-later"), registry, "/reg"),
                package("symphonia", Some("MPL-2.0"), registry, "/reg"),
                package("parry3d", Some("Apache-2.0"), None, "/sdk/crates/vendor"),
                package("test-gpl", Some("GPL-3.0-only"), registry, "/reg"),
            ],
            "resolve":{"root":null,"nodes":[
                {"id":"engine_android","deps":[dep("engine_core",json!(null)),dep("serde",json!(null)),dep("memchr",json!(null)),
                    dep("unicode-ident",json!("build")),dep("encoding_rs",json!(null)),dep("linux-raw",json!(null)),
                    dep("r-efi",json!(null)),dep("symphonia",json!(null)),dep("test-gpl",json!("dev"))]},
                {"id":"engine_core","deps":[dep("parry3d",json!(null))]},
                {"id":"serde","deps":[]},{"id":"memchr","deps":[]},{"id":"unicode-ident","deps":[]},
                {"id":"encoding_rs","deps":[]},{"id":"linux-raw","deps":[]},{"id":"r-efi","deps":[]},
                {"id":"symphonia","deps":[]},{"id":"parry3d","deps":[]},{"id":"test-gpl","deps":[]},
            ]}
        })
    }

    /// The wrapper route: a one-member workspace whose game and `engine_*` crates are path
    /// packages without a licence, and the resolve root is the wrapper.
    fn wrapper_graph() -> Value {
        let mut graph = sdk_graph();
        graph["packages"].as_array_mut().unwrap().push(json!({
            "id":"wrapper","name":"engine_native_application","version":"0.1.0","license":null,"source":null,
            "authors":[],"repository":null,"manifest_path":"/game/.engine/android-player/Cargo.toml"}));
        graph["resolve"]["root"] = json!("wrapper");
        graph["resolve"]["nodes"].as_array_mut().unwrap().push(
            json!({"id":"wrapper","deps":[{"pkg":"engine_android","dep_kinds":[{"kind":null,"target":null}]}]}),
        );
        graph
    }
    fn names(packages: &[Package]) -> Vec<&str> {
        packages.iter().map(|p| p.name.as_str()).collect()
    }
    const EXPECTED: [&str; 8] = [
        "encoding_rs",
        "linux-raw",
        "memchr",
        "parry3d",
        "r-efi",
        "serde",
        "symphonia",
        "unicode-ident",
    ];

    #[test]
    fn the_sdk_route_lists_third_party_over_normal_and_build_edges() {
        let packages = third_party(
            &sdk_graph(),
            Path::new(SDK),
            Start::Package("engine_android"),
        )
        .unwrap();
        assert_eq!(
            names(&packages),
            EXPECTED,
            "first party and the dev-only crate are absent"
        );
        check(&packages).unwrap();
    }

    #[test]
    fn the_wrapper_route_passes_with_path_crates_unlisted_and_the_vendored_one_listed() {
        let packages = third_party(&wrapper_graph(), Path::new(SDK), Start::Root).unwrap();
        assert_eq!(names(&packages), EXPECTED);
        check(&packages).unwrap();
    }

    #[test]
    fn copyleft_missing_and_unlisted_licences_fail() {
        let with = |name: &str, license: Value| {
            let mut graph = sdk_graph();
            for p in graph["packages"].as_array_mut().unwrap() {
                if p["name"] == name {
                    p["license"] = license.clone();
                }
            }
            let packages =
                third_party(&graph, Path::new(SDK), Start::Package("engine_android")).unwrap();
            check(&packages)
        };
        for (license, copyleft) in [
            ("GPL-3.0-only", true),
            ("LGPL-2.1-or-later", true),
            ("AGPL-3.0-or-later", true),
            ("MPL-2.0", false),
            ("MIT AND GPL-2.0", true),
        ] {
            let error = with("serde", json!(license)).unwrap_err();
            assert_eq!(error.code, "licence_denied", "{license}");
            assert_eq!(error.details["crate"], "serde");
            assert_eq!(error.details["copyleft"], copyleft, "{license}");
        }
        assert_eq!(
            with("serde", json!(null)).unwrap_err().code,
            "licence_missing"
        );
        // MPL-2.0 is allowed for the named symphonia crates alone.
        assert!(with("symphonia", json!("MPL-2.0")).is_ok());
        assert_eq!(
            with("symphonia", json!("GPL-2.0")).unwrap_err().code,
            "licence_denied"
        );
        assert_eq!(
            with("serde", json!("MIT OR")).unwrap_err().code,
            "licence_denied"
        );
    }

    #[test]
    fn expressions_follow_or_and_with_and_the_legacy_slash() {
        let ok = |expr: &str| satisfy(expr, "x").is_ok();
        assert!(ok("MIT/Apache-2.0"));
        assert!(ok("MIT OR GPL-3.0-only"));
        assert!(!ok("MIT AND GPL-3.0-only"));
        assert!(ok("(MIT OR Apache-2.0) AND Unicode-3.0"));
        assert!(ok("(Apache-2.0 OR MIT) AND BSD-3-Clause"));
        assert!(ok("Apache-2.0 WITH LLVM-exception"));
        assert!(!ok("GPL-2.0-only WITH Classpath-exception-2.0"));
        assert!(ok("MIT OR Apache-2.0 OR LGPL-2.1-or-later"));
    }

    #[test]
    fn notices_are_sorted_deterministic_and_carry_standard_texts_once() {
        let packages = third_party(
            &sdk_graph(),
            Path::new(SDK),
            Start::Package("engine_android"),
        )
        .unwrap();
        let files = |p: &Package| {
            if p.name == "serde" {
                vec![(
                    "LICENSE-MIT".to_string(),
                    "serde licence text\r\n".to_string(),
                )]
            } else {
                Vec::new()
            }
        };
        let module = LicenseFile {
            module: "m.one".into(),
            path: "LICENSES/a.txt".into(),
            text: "module text\n".into(),
        };
        let texts = licence_dir(&sdk_root());
        let text = generate(&packages, &files, std::slice::from_ref(&module), &texts).unwrap();
        assert_eq!(
            text,
            generate(&packages, &files, &[module], &texts).unwrap()
        );
        assert!(!text.contains('\r'));
        let order: Vec<usize> = [
            "== encoding_rs",
            "== memchr",
            "== serde 1.0.0",
            "== symphonia",
            "== unicode-ident",
            "== Android template runtime",
            "== Module m.one",
            "== Standard licence texts",
        ]
        .iter()
        .map(|marker| text.find(marker).unwrap_or_else(|| panic!("{marker}")))
        .collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
        assert!(text.contains("serde licence text"));
        assert_eq!(text.matches("-- MPL-2.0 --").count(), 1);
        assert_eq!(text.matches("-- Apache-2.0 --").count(), 1);
        assert!(text.contains("-- LLVM-exception --") && text.contains("-- Unicode-3.0 --"));
    }

    #[test]
    fn deny_toml_carries_the_same_allowlist() {
        let deny: toml::Value =
            toml::from_str(&std::fs::read_to_string(sdk_root().join("deny.toml")).unwrap())
                .unwrap();
        let strings = |value: &toml::Value| -> Vec<String> {
            value
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        };
        let licenses = &deny["licenses"];
        let mut allow = strings(&licenses["allow"]);
        let mut expected: Vec<String> = ALLOWED.iter().map(|s| s.to_string()).collect();
        allow.sort();
        expected.sort();
        assert_eq!(allow, expected);
        let exceptions = licenses["exceptions"].as_array().unwrap();
        let mut crates: Vec<String> = exceptions
            .iter()
            .inspect(|e| assert_eq!(strings(&e["allow"]), ["MPL-2.0"]))
            .map(|e| e["crate"].as_str().unwrap().to_string())
            .collect();
        crates.sort();
        let mut expected: Vec<String> = MPL_CRATES.iter().map(|s| s.to_string()).collect();
        expected.sort();
        assert_eq!(crates, expected);
    }
}
