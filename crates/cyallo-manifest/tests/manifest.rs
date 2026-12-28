//! `cyallo.toml` (Q31): parsing it, finding a file's component, and loading
//! a component with its path imports.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use cyallo_air::{Options, analyze};
use cyallo_manifest::{
    ComponentRoot, Files, Import, ImportSource, Manifest, ManifestError, World, load, locate,
};

/// Files held in memory, by path.
struct Memory(HashMap<PathBuf, String>);

impl Memory {
    fn new(files: &[(&str, &str)]) -> Self {
        Self(
            files
                .iter()
                .map(|&(path, text)| (PathBuf::from(path), text.to_owned()))
                .collect(),
        )
    }
}

impl Files for Memory {
    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        self.0.get(path).map(|text| text.as_bytes().to_vec())
    }
}

#[test]
fn a_full_manifest() {
    let manifest = Manifest::parse(
        r#"
        [component]
        name = "shout"
        version = "0.1.0"
        entry = "src/lib.ya"

        [world]
        sdk = "host_sdk@^1.2"
        name = "Extension"

        [imports]
        text = { path = "../text" }
        json = "^2.1"
        "#,
    )
    .expect("a valid manifest");
    assert_eq!(
        manifest,
        Manifest {
            name: "shout".into(),
            version: Some("0.1.0".into()),
            entry: Some("src/lib.ya".into()),
            world: Some(World {
                sdk: "host_sdk@^1.2".into(),
                name: "Extension".into(),
            }),
            imports: vec![
                Import {
                    name: "text".into(),
                    source: ImportSource::Path("../text".into()),
                },
                Import {
                    name: "json".into(),
                    source: ImportSource::Version("^2.1".into()),
                },
            ],
        }
    );
}

#[test]
fn manifest_errors() {
    let error = |text: &str| Manifest::parse(text).expect_err("invalid").to_string();
    assert_eq!(error(""), "`component.name` is missing");
    assert_eq!(
        error("[component]\nname = 1"),
        "`component.name` must be a string"
    );
    assert_eq!(
        error("[component]\nname = \"a\"\nnmae = \"b\""),
        "unknown key `component.nmae`"
    );
    assert_eq!(error("[package]\nname = \"a\""), "unknown key `package`");
    assert_eq!(
        error("[component]\nname = \"a\"\n[world]\nsdk = \"s\""),
        "`world.name` is missing"
    );
    assert_eq!(
        error("[component]\nname = \"a\"\n[imports]\nt = { git = \"x\" }"),
        "unknown key `imports.t.git`"
    );
    assert!(matches!(
        Manifest::parse("[component"),
        Err(ManifestError::Syntax(_))
    ));
}

#[test]
fn a_file_belongs_to_the_nearest_manifest() {
    let files = Memory::new(&[
        ("app/cyallo.toml", "[component]\nname = \"app\""),
        ("app/main.ya", ""),
        ("app/net/http.ya", ""),
        ("app/plugins/p/cyallo.toml", "[component]\nname = \"p\""),
        ("app/plugins/p/lib.ya", ""),
    ]);
    let at = |path: &str| locate(Path::new(path), &files).expect("found");
    let app = at("app/net/http.ya");
    assert_eq!(
        (app.dir.as_path(), app.entry.as_str()),
        (Path::new("app"), "main.ya")
    );
    // A subfolder with its own manifest is another component, and its
    // entry is `lib.ya` when there is no `main.ya`.
    let plugin = at("app/plugins/p/lib.ya");
    assert_eq!(
        (plugin.dir.as_path(), plugin.entry.as_str()),
        (Path::new("app/plugins/p"), "lib.ya")
    );
    // A folder works as well as a file in it.
    assert_eq!(at("app/plugins/p"), plugin);
    // A file with no manifest above it is a component of its own.
    assert_eq!(
        at("scripts/tool.ya"),
        ComponentRoot {
            dir: PathBuf::from("scripts"),
            entry: "tool.ya".into(),
            manifest: None,
        }
    );
}

#[test]
fn path_imports_are_bound_by_name() {
    let files = Memory::new(&[
        (
            "app/cyallo.toml",
            "[component]\nname = \"app\"\n[imports]\ntext = { path = \"../text\" }\nother = \"^1\"",
        ),
        (
            "app/main.ya",
            "proc main() { text::loud(); text::quiet(); }",
        ),
        ("text/cyallo.toml", "[component]\nname = \"text\""),
        ("text/lib.ya", "pub fn loud() {} fn quiet() {}"),
    ]);
    let root = locate(Path::new("app/main.ya"), &files).expect("found");
    let loaded = load(&root, &files, Options::default());
    let problems: Vec<String> = loaded
        .problems
        .iter()
        .map(|p| p.error.to_string())
        .collect();
    assert_eq!(
        problems,
        ["import `other`: only path imports are read for now; write `other = { path = \"..\" }`"]
    );
    let analysis = analyze(&loaded.program).expect("a thread starts");
    let errors: Vec<String> = analysis
        .errors
        .iter()
        .map(|e| e.display(&loaded.program, &analysis.types).to_string())
        .collect();
    assert_eq!(
        errors,
        ["this item isn't `pub`: it is visible only in its own component"]
    );
    let text = loaded
        .dirs
        .iter()
        .find(|(_, dir)| dir == Path::new("text"))
        .map(|&(id, _)| id)
        .expect("text is loaded");
    assert_eq!(loaded.dir(text), Some(Path::new("text")));
}

#[test]
fn a_file_in_another_components_folder_is_not_a_module() {
    let files = Memory::new(&[
        ("app/cyallo.toml", "[component]\nname = \"app\""),
        ("app/main.ya", "mod sub; proc main() {}"),
        ("app/sub/cyallo.toml", "[component]\nname = \"sub\""),
        ("app/sub/mod.ya", ""),
    ]);
    let root = locate(Path::new("app/main.ya"), &files).expect("found");
    let loaded = load(&root, &files, Options::default());
    let types = cyallo_air::types::TypeTable::default();
    let errors: Vec<String> = loaded
        .program
        .errors
        .iter()
        .map(|e| e.display(&loaded.program, &types).to_string())
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("sub"), "{errors:?}");
}

/// Files held in memory, seen from the folder [`HERE`].
struct FromHere(Memory);

const HERE: &str = "/work/app";

impl Files for FromHere {
    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        self.0.read(&Path::new(HERE).join(path))
    }

    fn current_dir(&self) -> Option<PathBuf> {
        Some(PathBuf::from(HERE))
    }
}

/// A path relative to the current folder is of the same component as its
/// absolute path: the manifest may be above the current folder, and a
/// component that imports this one back finds it, not a second copy.
#[test]
fn a_relative_path_is_of_the_same_component() {
    let files = FromHere(Memory::new(&[
        (
            "/work/app/cyallo.toml",
            "[component]\nname = \"app\"\n[imports]\ntext = { path = \"../text\" }\n",
        ),
        (
            "/work/app/main.ya",
            "pub const P = record { a: i64 };\nproc main() -> i64 { text::two(P { a: 1 }) }\n",
        ),
        (
            "/work/text/cyallo.toml",
            "[component]\nname = \"text\"\n[imports]\napp = { path = \"../app\" }\n",
        ),
        (
            "/work/text/lib.ya",
            "pub fn two(p: app::P) -> i64 { p.a }\n",
        ),
    ]));
    let root = locate(Path::new("main.ya"), &files).expect("a good manifest");
    let loaded = load(&root, &files, Options::default());
    assert_eq!(loaded.problems, []);
    assert_eq!(loaded.dirs.len(), 2);
    let analysis = analyze(&loaded.program).expect("it is analysed");
    assert!(analysis.errors.is_empty(), "{:?}", analysis.errors);

    let files = FromHere(Memory::new(&[(
        "/work/cyallo.toml",
        "[component]\nname = \"work\"\n",
    )]));
    let root = locate(Path::new("main.ya"), &files).expect("a good manifest");
    assert_eq!(root.dir, Path::new("/work"));
}
