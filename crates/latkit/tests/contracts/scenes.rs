//! The scenes in `npm/test/scenes.js` decode with every option read, so the JSON form TypeScript
//! checks is the form latkit reads.

use std::collections::BTreeSet;

use latkit::{Scene, Space};

#[test]
fn the_npm_fixture_decodes() {
    let source = include_str!("../../../../npm/test/scenes.js");
    let (_, array) = source.split_once("export default ").expect("fixture exports the scene array");
    let scenes: Vec<serde_json::Value> =
        serde_json::from_str(array.trim().trim_end_matches(';')).expect("the array is JSON");
    let mut forms = BTreeSet::new();
    for (i, scene) in scenes.into_iter().enumerate() {
        let shorthand = scene["space"].is_string();
        let scene = match serde_json::from_value::<Scene>(scene) {
            Ok(scene) => scene,
            Err(error) => panic!("scene {i} does not decode: {error}"),
        };
        let space = match scene.space() {
            Space::Earth(_) => "earth",
            Space::Plane(_) => "plane",
            Space::Plot(_) => "plot",
        };
        forms.insert((space, shorthand));
        // Without sources, each mark misses its dataset. Anything else is an option left out.
        let failures = scene.failures(&[]).expect("no sources to clash");
        let left: Vec<_> = failures.iter().filter(|f| !f.to_string().contains("no source provides")).collect();
        assert!(left.is_empty(), "scene {i} leaves out options: {left:?}");
    }
    for space in ["plane", "earth", "plot"] {
        assert!(forms.contains(&(space, true)), "missing {space} shorthand");
        assert!(forms.contains(&(space, false)), "missing {space} options");
    }
}
