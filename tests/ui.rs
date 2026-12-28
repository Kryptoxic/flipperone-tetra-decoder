//! The panel, drawn without a device and compared with approved images.
//!
//! `BLESS=1 cargo test --features render --test ui` writes the images in `tests/ui/golden/`. Look at
//! every image that changed before committing it.

mod support;

use std::path::{Path, PathBuf};

use support::panel;
use tetra::app::board::Board;
use tetra::ui::model::{Actions, Body, Key, Keys, PageModel, PageView};
use tetra::ui::{PANEL_HEIGHT, PANEL_WIDTH, Picture, Status, palette, render};

/// Fails unless every pixel is one of the design's greys. Only for pages with an empty status bar:
/// the icons on it have greys of their own.
fn assert_only_palette(frame: &[u8]) {
    let allowed = palette();
    let wrong: Vec<String> = frame
        .iter()
        .enumerate()
        .filter(|(_, grey)| !allowed.contains(grey))
        .take(8)
        .map(|(at, grey)| format!("({}, {}) = {grey}", at % PANEL_WIDTH, at / PANEL_WIDTH))
        .collect();
    assert!(wrong.is_empty(), "greys outside the design: {wrong:?}");
}

fn read_png(path: &Path, scale: usize) -> Vec<u8> {
    let file = std::fs::File::open(path)
        .unwrap_or_else(|error| panic!("{}: {error}. Run with BLESS=1", path.display()));
    let mut reader = png::Decoder::new(file).read_info().expect("PNG header");
    let mut pixels = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut pixels).expect("PNG data");
    assert_eq!(
        (info.width as usize, info.height as usize),
        (PANEL_WIDTH * scale, PANEL_HEIGHT * scale)
    );
    assert_eq!(
        (info.color_type, info.bit_depth),
        (png::ColorType::Grayscale, png::BitDepth::Eight)
    );
    pixels.truncate(info.buffer_size());
    pixels
}

fn write_png(path: &Path, frame: &[u8], scale: usize) {
    std::fs::create_dir_all(path.parent().expect("a directory")).expect("create the directory");
    let file = std::fs::File::create(path).expect("create the image");
    let mut encoder = png::Encoder::new(
        file,
        (PANEL_WIDTH * scale) as u32,
        (PANEL_HEIGHT * scale) as u32,
    );
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("PNG header");
    writer.write_image_data(frame).expect("PNG data");
}

/// Compares a frame with the approved image called `name`. Returns what is wrong.
fn compare(name: &str, frame: &[u8]) -> Option<String> {
    let golden = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/ui/golden")
        .join(name)
        .with_extension("png");
    if std::env::var_os("BLESS").is_some() {
        write_png(&golden, frame, 1);
        return None;
    }
    if golden.exists() && frame == read_png(&golden, 1) {
        return None;
    }
    let actual = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(name)
        .with_extension("png");
    write_png(&actual, frame, 1);
    Some(format!(
        "{name} differs from {}. It now looks like {}",
        golden.display(),
        actual.display()
    ))
}

/// The pages shown in `README.md` and the user guide.
const README: [&str; 9] = [
    "live_noise",
    "bandwidth",
    "carriers_some",
    "live_named",
    "no_speech",
    "live_encrypted",
    "cell_heard",
    "log_calls",
    "spectrum",
];

/// The same picture three times as big, because browsers blur small ones. It is made here so that the
/// documents never show a page that has changed since.
fn for_readme(name: &str, frame: &[u8]) -> Option<String> {
    const SCALE: usize = 3;
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("docs/images")
        .join(name)
        .with_extension("png");
    let mut big = Vec::new();
    for row in frame.chunks(PANEL_WIDTH) {
        let wide: Vec<u8> = row.iter().flat_map(|grey| [*grey; SCALE]).collect();
        (0..SCALE).for_each(|_| big.extend_from_slice(&wide));
    }
    if std::env::var_os("BLESS").is_some() {
        write_png(&path, &big, SCALE);
        return None;
    }
    let is_same = path.exists() && read_png(&path, SCALE) == big;
    (!is_same).then(|| format!("{} is out of date: run with BLESS=1", path.display()))
}

#[test]
fn the_panel_is_256_by_144() {
    assert_eq!((PANEL_WIDTH, PANEL_HEIGHT), (256, 144));
}

/// The first place where these rows of two frames differ. The framework's scrollbar goes down to the edge
/// beside the soft keys, so the last columns do not count.
fn difference(a: &[u8], b: &[u8], rows: std::ops::Range<usize>) -> Option<(usize, usize)> {
    let mut places = rows.flat_map(|y| (0..PANEL_WIDTH - 6).map(move |x| (x, y)));
    places.find(|(x, y)| a[y * PANEL_WIDTH + x] != b[y * PANEL_WIDTH + x])
}

// One test, because the toolkit has one window per thread and opening it takes longest.
#[test]
fn every_page_looks_as_approved() {
    let mut wrong = Vec::new();
    let mut names = Vec::new();
    for mut scene in panel::all() {
        let name = scene.name;
        names.push(format!("{name}.png"));
        let Picture { pixels, texts } = render(
            &mut scene.nav,
            &mut scene.board,
            scene.down,
            Status::default(),
        );
        assert_eq!(pixels.len(), PANEL_WIDTH * PANEL_HEIGHT);
        assert_only_palette(&pixels);
        for text in &texts {
            assert!(!text.text.is_empty(), "{name}: {texts:?}");
            assert!(text.right <= text.limit, "{name}: {text:?} is cut off");
            assert!(text.left >= 0 && text.limit <= PANEL_WIDTH as i32);
            assert!(text.text.is_ascii(), "{name}: {text:?} has no glyphs");
        }
        // The bars at the top and bottom are the framework's: the same as on a page with nothing on it.
        let keys = scene.nav.view(&mut scene.board).keys;
        let empty = blank(keys);
        for (bar, part) in [("status bar", 0..13), ("soft keys", 130..144)] {
            assert_eq!(difference(&pixels, &empty, part), None, "{name}: {bar}");
        }
        wrong.extend(compare(name, &pixels));
        if README.contains(&name) {
            wrong.extend(for_readme(name, &pixels));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // No image is left of a page that is gone.
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/ui/golden");
    for file in std::fs::read_dir(dir).expect("the images") {
        let file = file.expect("a file").file_name().into_string();
        let file = file.expect("a plain name");
        assert!(names.contains(&file), "{file} belongs to no page");
    }
}

/// A page with nothing between the bars.
#[derive(Debug)]
struct Blank(Keys);

impl PageModel for Blank {
    fn view(&self, _: &Board) -> PageView {
        PageView::new(Body::Detail(Vec::new()), self.0)
    }
    fn key(&mut self, _: Key, _: usize, _: &Board) -> Actions {
        Actions::new()
    }
}

fn blank(keys: Keys) -> Vec<u8> {
    let mut nav = panel::on(Blank(keys));
    render(&mut nav, &mut panel::ready(), 0, Status::default()).pixels
}

#[test]
fn letters_the_panel_does_not_have_are_replaced() {
    let mut board = panel::ready();
    board.settings.set_name(4711, "Wächter Łódź\n\u{7}日本");
    let mut nav = panel::on(tetra::ui::model::groups::GroupsPage);
    let picture = render(&mut nav, &mut board, 0, Status::default());
    let texts: Vec<_> = picture
        .texts
        .iter()
        .map(|placed| placed.text.as_str())
        .collect();
    let line = texts
        .iter()
        .find(|text| text.starts_with("4711"))
        .expect("the group");
    assert!(line.contains("chter Lodz"), "{line}");
    assert!(
        line.is_ascii() && !line.contains(char::is_control),
        "{line}"
    );
    // What is kept is what was typed.
    assert!(
        board
            .settings
            .name(4711)
            .expect("a name")
            .starts_with("Wächter Łódź")
    );
}
