//! Every menu on a stage without a game: the real client scripts of `resources/` run against made-up answers, frame by
//! frame, as the scenes in `bridge/gallery/*.lua` tell them. A scene fails when a script raises an error, sends the
//! screen nonsense or takes too long.
//!
//! `RFO_GALLERY=<folder> cargo test -p rfo-bridge gallery` also writes the pictures the scenes ask for there, one JSON
//! list of drawing calls each. `RFO_SCENES=<part of a name>` runs only some of them, `RFO_OLD=1` all of them as on a
//! bridge from before the shapes and the movements.

use crate::client_lua::ClientLuaVm;
use crate::paint::{self, fake, Item};
use mlua::{Function, Table, Thread, ThreadStatus};
use rfo_shared::ClientScript;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};

/// The game's frames, at 30 in a second.
const FRAME_MS: u64 = 33;
/// A scene that has not ended by then never will.
const LONGEST: usize = 6_000;
const WINDOW: (f32, f32) = (1920.0, 1080.0);

fn folder(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(name)
}

fn script(resource: &str, name: &str, path: &Path) -> ClientScript {
    let code = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    ClientScript { resource: resource.into(), name: name.into(), code: code.trim_start_matches('\u{feff}').into() }
}

fn sorted(dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    all.sort();
    all
}

/// The stage, every client script in the server's order, and the scenes of one file.
fn scripts(scenes: &Path) -> Vec<ClientScript> {
    let resources = std::env::var_os("RFO_RESOURCES").map_or_else(|| folder("../resources"), PathBuf::from);
    let stage = Some(scenes.with_file_name("stage.lua")).filter(|p| p.is_file());
    let mut all = vec![script("!stage", "stage.lua", &stage.unwrap_or_else(|| folder("gallery/stage.lua")))];
    if scenes.ends_with("old.lua") {
        all[0].code.insert_str(0, "OLD_BRIDGE = '0.2.9' ");
    } else if std::env::var_os("RFO_OLD").is_some() {
        all[0].code.insert_str(0, "OLD_BRIDGE = true ");
    }
    for dir in sorted(&resources).into_iter().filter(|d| d.join("resource.toml").is_file()) {
        let manifest: toml::Table = fs::read_to_string(dir.join("resource.toml")).unwrap().parse().unwrap();
        let name = manifest["name"].as_str().unwrap();
        for file in manifest.get("client_scripts").and_then(|l| l.as_array()).into_iter().flatten() {
            let file = file.as_str().unwrap();
            all.push(script(name, file, &dir.join(file)));
        }
    }
    all.push(script("!scenes", "scenes.lua", scenes));
    all
}

thread_local! {
    /// What the scripts drew on the phone's screen in this frame.
    static PHONE: RefCell<Vec<Item>> = const { RefCell::new(Vec::new()) };
}

struct Stage {
    vm: ClientLuaVm,
    stage: Table,
    now: u64,
}

impl Stage {
    fn new(scenes: &Path) -> Self {
        crate::pages::close_all();
        paint::clear();
        fake::drawn();
        crate::logged();
        let mut vm = ClientLuaVm::new();
        let all = scripts(scenes);
        vm.reload_scripts(&all, Vec::new());
        complain("loading");
        // What goes to the phone's screen is a picture of its own.
        let draw = vm.lua().create_function(|_, draw: Function| {
            let before = fake::drawn();
            let done = paint::on_phone(|| draw.call::<()>(()));
            PHONE.with_borrow_mut(|p| *p = fake::drawn());
            before.iter().for_each(fake::note);
            done.map(|()| true)
        });
        if let Ok(phone) = vm.lua().globals().get::<Table>("phone") {
            phone.set("draw", draw.unwrap()).unwrap();
        }
        let stage: Table = vm.lua().globals().get("stage").unwrap();
        let now = stage.get("clock").unwrap();
        Self { vm, stage, now }
    }

    /// One frame of the game with the scene and the scripts in it.
    fn frame(&mut self, scene: &Thread, what: &str) -> Vec<Item> {
        self.now += FRAME_MS;
        PHONE.take();
        self.stage.set("clock", self.now).unwrap();
        paint::frame(self.now, Some(WINDOW));
        if scene.status() == ThreadStatus::Resumable {
            scene.resume::<()>(()).unwrap_or_else(|e| panic!("{what}: {e}"));
        }
        let mail: Table = self.stage.get("mail").unwrap();
        for letter in mail.sequence_values::<Table>() {
            let letter = letter.unwrap();
            let (event, text): (String, String) = (letter.get(1).unwrap(), letter.get(2).unwrap());
            self.vm.dispatch_net_event(&event, &text);
        }
        mail.clear().unwrap();
        self.vm.tick();
        paint::end();
        complain(what);
        self.stage.get::<Function>("after").unwrap().call::<()>(()).unwrap();
        let items = fake::drawn();
        items.iter().for_each(|i| check(i, what));
        PHONE.with_borrow(|p| p.iter().for_each(|i| check(i, what)));
        let clips = |f: fn(&Item) -> bool| items.iter().filter(|i| f(i)).count();
        assert_eq!(clips(|i| matches!(i, Item::Clip { .. })), clips(|i| matches!(i, Item::Unclip)), "{what}: a clip without an end");
        items
    }
}

fn complain(what: &str) {
    let log = crate::logged();
    let bad: Vec<_> = log.iter().filter(|l| l.contains("rror")).collect();
    assert!(bad.is_empty(), "{what}: {bad:#?}");
}

fn check(item: &Item, what: &str) {
    let numbers: Vec<f32> = match item {
        Item::Rect { at, .. } | Item::Gradient { at, .. } | Item::Clip { at } | Item::Blur { at, .. } => {
            assert!(at[2] >= 0.0 && at[3] >= 0.0, "{what}: turned inside out: {item:?}");
            at.to_vec()
        }
        Item::Text { text, x, y, size, .. } => {
            assert!((0.004..0.4).contains(size), "{what}: {item:?}");
            assert!(!text.contains("nil") && !text.contains('\u{fffd}'), "{what}: {item:?}");
            vec![*x, *y]
        }
        Item::Poly { xy, .. } | Item::Fade { xy, .. } => xy.clone(),
        Item::Line { at, width, .. } => at.iter().copied().chain([*width]).collect(),
        Item::Unclip => Vec::new(),
    };
    assert!(numbers.iter().all(|n| n.is_finite() && n.abs() < 20.0), "{what}: {item:?}");
}

fn picture(items: &[Item]) -> Value {
    let one = |item: &Item| match item {
        Item::Rect { at, rgba } => json!({ "rect": at, "rgba": rgba }),
        Item::Blur { at, tint, .. } => json!({ "rect": at, "rgba": tint }),
        Item::Gradient { at, from, to, across, radius } => {
            json!({ "gradient": at, "from": from, "to": to, "across": across, "radius": radius })
        }
        Item::Text { text, x, y, size, rgba, align, font } => {
            json!({ "text": text, "x": x, "y": y, "size": size, "rgba": rgba, "align": align, "font": font })
        }
        Item::Poly { xy, rgba } => json!({ "poly": xy, "rgba": rgba }),
        Item::Fade { .. } => unreachable!("drawn as shapes"),
        Item::Line { at, width, rgba } => json!({ "line": at, "width": width, "rgba": rgba }),
        Item::Clip { at } => json!({ "clip": at }),
        Item::Unclip => json!({ "unclip": true }),
    };
    let phone: Vec<_> = PHONE.with_borrow(|p| p.iter().map(one).collect());
    json!({
        "aspect": WINDOW.0 / WINDOW.1,
        "fonts": fake::made(),
        "items": items.iter().map(one).collect::<Vec<_>>(),
        "phone": phone,
    })
}

fn play(file: &Path, out: Option<&Path>, only: &str) -> usize {
    let names: Vec<String> = Stage::new(file).stage.get("names").unwrap();
    assert!(!names.is_empty(), "{}: no scene in it", file.display());
    let mut played = 0;
    for name in names.iter().filter(|n| n.contains(only)) {
        let mut stage = Stage::new(file);
        let scene: Function = stage.stage.get::<Table>("scenes").unwrap().get(name.as_str()).unwrap();
        let scene = stage.vm.lua().create_thread(scene).unwrap();
        let mut frames = 0;
        while scene.status() == ThreadStatus::Resumable {
            let items = stage.frame(&scene, name);
            let shots: Table = stage.stage.get("shots").unwrap();
            for shot in shots.sequence_values::<String>() {
                if let Some(out) = out {
                    fs::write(out.join(format!("{}.json", shot.unwrap())), picture(&items).to_string()).unwrap();
                }
            }
            shots.clear().unwrap();
            frames += 1;
            assert!(frames < LONGEST, "{name}: it does not end");
        }
        played += 1;
    }
    played
}

#[test]
fn every_menu_works_on_the_stage() {
    let _turn = crate::one_test_at_a_time();
    let out = std::env::var_os("RFO_GALLERY").map(PathBuf::from);
    if let Some(out) = &out {
        fs::create_dir_all(out).unwrap();
    }
    let only = std::env::var("RFO_SCENES").unwrap_or_default();
    let scenes = std::env::var_os("RFO_SCENE_FILES").map_or_else(|| folder("gallery"), PathBuf::from);
    let files = sorted(&scenes).into_iter().filter(|p| p.extension().is_some_and(|e| e == "lua"));
    let played: usize =
        files.filter(|p| p.file_name().is_some_and(|n| n != "stage.lua")).map(|p| play(&p, out.as_deref(), &only)).sum();
    assert!(played > 0, "no scene is called {only:?}");
    println!("{played} scenes");
    crate::pages::close_all();
    paint::clear();
}
