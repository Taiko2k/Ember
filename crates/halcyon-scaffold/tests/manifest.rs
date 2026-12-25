mod common;

use std::os::unix::fs::symlink;
use std::path::Path;

use common::Place;
use halcyon_scaffold::{InputType, Root, find};

const GOOD: &str = r#"
id = "good"
name = "Good"
protocol = 1
run = ["sh", "main.sh"]
needs = ["sh", "surely-not-installed"]
network = ["localhost"]
later = "unknown fields are fine"
[[menu]]
id = "convert"
label = "Convert"
icon = "a.svg"
kinds = ["video"]
extensions = [".PNG"]
ask = true
title = "Convert to"
choices = [{ id = "one", label = "One" }, { id = "two", label = "Two" }]
[[menu]]
id = "reword"
label = "Other words"
extensions = ["png"]
ask = true
text = "Print again"
[[gizmo]]
id = "printer"
label = "Printer"
speak = true
output = true
run = "Print"
guide = """
To make a picture, set the prompt.
Then run Print."""
body = "photo-printer"
[[gizmo.input]]
id = "model"
label = "Model"
type = "choice"
extensions = ["safetensors"]
[[gizmo.input]]
id = "image"
label = "Image"
type = "file"
kinds = ["image"]
[[gizmo.input]]
id = "home"
label = "Home"
type = "folder"
[[gizmo.input]]
id = "words"
label = "Words"
type = "text"
[[gizmo.menu]]
id = "open-folder"
label = "Open folder"
icon = "a.svg"
[[gizmo.menu]]
id = "other"
label = "Other"
"#;

fn roots(place: &Place) -> Vec<Root> {
    vec![
        Root { path: place.0.join("builtin"), builtin: true },
        Root { path: place.0.join("user"), builtin: false },
        Root { path: place.0.join("not-there"), builtin: false },
    ]
}

#[test]
fn reads_a_good_one() {
    let place = Place::new();
    let folder = place.manifest("builtin", "good", GOOD);
    std::fs::write(folder.join("a.svg"), "<svg/>").unwrap();
    let found = find(&roots(&place), |s| s.enabled);
    assert!(found.problems.is_empty(), "{:?}", found.problems);
    let s = &found.scaffolds[0];
    assert!(s.enabled && s.builtin);
    assert_eq!(s.missing, ["surely-not-installed"]);
    let item = &s.menu[0];
    assert_eq!(item.icon.as_deref(), Some(folder.join("a.svg").as_path()));
    assert_eq!(item.choices.len(), 2);
    assert!(item.matches("video", Path::new("x")) && item.matches("other", Path::new("x.pNg")));
    assert!(!item.matches("image", Path::new("x.jpg")));
    assert_eq!((&item.text, s.menu[1].text.as_deref()), (&None, Some("Print again")));
    let gizmo = &s.gizmos[0];
    assert_eq!((gizmo.guide.as_deref(), gizmo.body.as_deref()), (Some("To make a picture, set the prompt.\nThen run Print."), Some("photo-printer")));
    assert_eq!(gizmo.run.as_deref(), Some("Print"));
    assert_eq!(gizmo.menu.iter().map(|m| (m.id.as_str(), m.icon.is_some())).collect::<Vec<_>>(), [("open-folder", true), ("other", false)]);
    let types: Vec<_> = gizmo.inputs.iter().map(|i| i.takes).collect();
    assert_eq!(types, [InputType::Choice, InputType::File, InputType::Folder, InputType::Text]);
    assert!(gizmo.inputs[0].accepts("other", Path::new("m.safetensors")));
    assert!(!gizmo.inputs[1].accepts("text", Path::new("a.txt")));
    assert!(gizmo.inputs[2].accepts("folder", Path::new("x")) && !gizmo.inputs[2].accepts("image", Path::new("x")));
}

#[test]
fn bad_ones_are_named_and_dont_stop_the_others() {
    let place = Place::new();
    let cases = [
        ("syntax", GOOD.replace("name =", "name"), "scaffold.toml"),
        ("version", GOOD.replace("protocol = 1", "protocol = 2"), "protocol 2"),
        ("other-id", GOOD.into(), "folder is called"),
        ("no-run", GOOD.replace(r#"["sh", "main.sh"]"#, "[]"), "`run` is empty"),
        ("run-out", GOOD.replace(r#"["sh","#, r#"["../x","#), "has to be in the scaffold's folder"),
        ("needs-path", GOOD.replace("surely-not", "/surely-not"), "by name only"),
        ("icon-up", GOOD.replace("a.svg", "../a.svg"), "has to be in the scaffold's folder"),
        ("icon-root", GOOD.replace("a.svg", "/a.svg"), "has to be in the scaffold's folder"),
        ("icon-link", GOOD.replace("a.svg", "link.svg"), "leads out"),
        ("icon-none", GOOD.replace("a.svg", "none.svg"), "can't be read"),
        ("choice", GOOD.replace(r#""two""#, r#""../two""#), "not allowed"),
        ("twice", GOOD.replace(r#""two""#, r#""one""#), "there are two"),
        ("applies", GOOD.replace("kinds = [\"video\"]", "").replace("extensions = [\".PNG\"]", ""), "needs `kinds`"),
        ("type", GOOD.replace("\"choice\"", "\"magic\""), "unknown variant"),
        ("inputs", GOOD.replace("id = \"image\"", "id = \"model\""), "there are two"),
        ("folder-kinds", GOOD.replace("type = \"folder\"", "type = \"folder\"\nkinds = [\"image\"]"), "takes a folder"),
        ("gizmo-menu", GOOD.replace("\"other\"", "\"open-folder\""), "there are two"),
        ("gizmo-icon", GOOD.replace("folder\"\nicon = \"a.svg", "folder\"\nicon = \"/etc/a.svg"), "scaffold's folder"),
        ("two-panels", GOOD.replace("text = \"Print", "choices = [{ id = \"a\", label = \"A\" }]\ntext = \"Print"), "both `text` and `choices`"),
        ("guide", GOOD.replace("To make a picture, set the prompt.\nThen run Print.", " "), "`guide` of"),
        ("body", GOOD.replace("photo-printer", "../x"), "not allowed"),
        ("label", GOOD.replace("\"Printer\"", "\" \""), "is empty"),
    ];
    std::fs::write(place.0.join("secret.svg"), "").unwrap();
    for (name, text, _) in &cases {
        let text = if *name == "other-id" { text.clone() } else { text.replace("id = \"good\"", &format!("id = \"{name}\"")) };
        let folder = place.manifest("builtin", name, &text);
        std::fs::write(folder.join("a.svg"), "").unwrap();
        symlink(place.0.join("secret.svg"), folder.join("link.svg")).unwrap();
    }
    let folder = place.manifest("builtin", "good", GOOD);
    std::fs::write(folder.join("a.svg"), "").unwrap();
    std::fs::create_dir(place.0.join("builtin/not-a-scaffold")).unwrap();
    let found = find(&roots(&place), |_| true);
    assert_eq!(found.scaffolds.len(), 1);
    assert_eq!(found.problems.len(), cases.len());
    for (name, _, expected) in &cases {
        let problem = found.problems.iter().find(|p| p.folder.ends_with(name)).unwrap();
        assert!(problem.text.contains(expected), "{name}: {}", problem.text);
    }
}

#[test]
fn a_built_in_one_cant_be_replaced() {
    let place = Place::new();
    for root in ["builtin", "user"] {
        let folder = place.manifest(root, "good", &GOOD.replace("Good", root));
        std::fs::write(folder.join("a.svg"), "").unwrap();
    }
    place.manifest("user", "mine", "id = \"mine\"\nname = \"Mine\"\nprotocol = 1\nrun = [\"sh\"]");
    let found = find(&roots(&place), |s| s.enabled);
    assert_eq!(found.scaffolds.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["builtin", "Mine"]);
    assert!(!found.scaffolds[1].enabled);
    assert!(found.problems[0].text.contains("already is"));
}

#[test]
fn the_built_in_scaffolds_are_in_order() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scaffolds");
    let found = find(&[Root { path: root, builtin: true }], |_| true);
    assert!(found.problems.is_empty(), "{:?}", found.problems);
    let ids: Vec<_> = found.scaffolds.iter().map(|s| s.id.as_str()).collect();
    assert!(ids.contains(&"discord-video") && ids.contains(&"image-convert"), "{ids:?}");
}
