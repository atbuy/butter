//! The pictures in `docs/images`: the README's and the website's
//! screenshots, and the frames of the recording. The app is the real one,
//! opening a sample collection in a Git repository and sending its requests
//! to a server that lives as long as the test. `make docs-images` runs this
//! and joins the frames.

use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AppContext as _, HeadlessAppContext, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    PlatformInput, WindowHandle, point, px, size,
};
use gpui_component::Root;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{Rgba, RgbaImage};

use butter_core::collection::Collection;
use butter_core::local::LocalSettings;
use butter_core::mock::Choice;
use butter_core::specification::Specification;
use butter_core::specification::sync::{Change, Changes};

use crate::actions;
use crate::settings::{Appearance, Settings};

const WIDTH: f32 = 1200.0;
const HEIGHT: f32 = 750.0;

/// Where the API spec's Changes tab and the button that makes them are.
const CHANGES: (f32, f32) = (380.0, 143.0);
const APPLY: (f32, f32) = (1120.0, 698.0);

/// The sample collection, but for the environments.
const FILES: [(&str, &str); 14] = [
    (
        "collection.butter",
        "format = 1\nname = \"Shop API\"\nspecification = \"openapi.yaml\"\n",
    ),
    (
        "authentication/folder.butter",
        "name = \"Authentication\"\norder = 1\n",
    ),
    ("orders/folder.butter", "name = \"Orders\"\norder = 2\n"),
    ("products/folder.butter", "name = \"Products\"\norder = 3\n"),
    (
        "authentication/log-in.butter",
        r#"name = "Log in"
method = "POST"
url = "{{baseUrl}}/login"

captures = [
  { name = "token", from = "res.body.token" },
]

assertions = [
  { check = "res.status", expect = "eq 200" },
]

[body]
type = "json"
content = '''
{
  "email": "{{email}}",
  "password": "{{password}}"
}
'''
"#,
    ),
    (
        "orders/list-orders.butter",
        r#"name = "List orders"
order = 1
method = "GET"
url = "{{baseUrl}}/orders?status=open&sort=newest&limit=3"

params = [
  { name = "status", value = "open" },
  { name = "sort", value = "newest" },
  { name = "limit", value = "3" },
  { name = "cursor", value = "", enabled = false },
]

assertions = [
  { check = "res.status", expect = "eq 200" },
  { check = "res.body.orders", expect = "length 3" },
]
"#,
    ),
    (
        "orders/get-order.butter",
        r#"name = "Get order"
order = 2
method = "GET"
url = "{{baseUrl}}/orders/1043"

assertions = [
  { check = "res.status", expect = "eq 200" },
  { check = "res.body.status", expect = "eq open" },
]
"#,
    ),
    (
        "orders/create-order.butter",
        r#"name = "Create order"
order = 3
method = "POST"
url = "{{baseUrl}}/orders"

assertions = [
  { check = "res.status", expect = "eq 201" },
]

[body]
type = "json"
content = '''
{
  "sku": "TPS-001",
  "quantity": 1
}
'''
"#,
    ),
    (
        "orders/create-order.test.js",
        r#"test("creates an open order", () => {
  expect(res.status).to.equal(201);
  expect(res.body.status).to.equal("open");
});

test("charges for every item", () => {
  const { quantity, total } = res.body;
  expect(total).to.equal(quantity * 24.5);
});
"#,
    ),
    (
        "orders/mark-as-shipped.butter",
        r#"name = "Mark as shipped"
order = 4
method = "PATCH"
url = "{{baseUrl}}/orders/1042"

assertions = [
  { check = "res.status", expect = "eq 200" },
]

[body]
type = "json"
content = '''
{ "status": "shipped" }
'''
"#,
    ),
    (
        "orders/cancel-order.butter",
        r#"name = "Cancel order"
order = 5
method = "DELETE"
url = "{{baseUrl}}/orders/1041"

assertions = [
  { check = "res.status", expect = "eq 204" },
]
"#,
    ),
    (
        "products/list-products.butter",
        r#"name = "List products"
order = 1
method = "GET"
url = "{{baseUrl}}/products"

assertions = [
  { check = "res.status", expect = "eq 200" },
]
"#,
    ),
    (
        "products/update-price.butter",
        r#"name = "Update price"
order = 2
method = "PUT"
url = "{{baseUrl}}/products/TPS-001/price"

assertions = [
  { check = "res.status", expect = "eq 200" },
]

[body]
type = "json"
content = '''
{ "price": 24.5 }
'''
"#,
    ),
    (
        "health-check.butter",
        r#"name = "Health check"
order = 4
method = "GET"
url = "{{baseUrl}}/health"

assertions = [
  { check = "res.status", expect = "eq 200" },
]
"#,
    ),
];

/// The API spec of the sample collection, with every request in it.
const SPEC: &str = include_str!("openapi.yaml");

/// The API spec with one more operation, which no request is for.
fn longer_spec(deprecated: bool) -> String {
    let operation = format!(
        r##"  /products/{{sku}}:
    get:
      tags: [Products]
      summary: Get product
      operationId: getProduct
      deprecated: {deprecated}
      parameters:
        - {{ name: sku, in: path, required: true, example: TPS-001, schema: {{ type: string }} }}
      responses:
        "200":
          description: The product
          content:
            application/json:
              schema: {{ $ref: "#/components/schemas/Product" }}
        "404": {{ description: No such product }}
"##
    );
    changed(
        SPEC,
        &[("components:\n", &format!("{operation}components:\n"))],
    )
}

/// `text` with each first part, which it must have, replaced by the second.
fn changed(text: &str, parts: &[(&str, &str)]) -> String {
    parts.iter().fold(text.to_owned(), |text, (from, to)| {
        assert!(text.contains(from), "the text has no {from}");
        text.replace(from, to)
    })
}

const ORDERS: &str = r#"{"orders":[{"id":1043,"status":"open","total":73.5,"customer":{"name":"Grace Hopper","city":"New York"},"items":[{"sku":"TPS-001","quantity":3}]},{"id":1042,"status":"open","total":24.5,"customer":{"name":"Alan Turing","city":"London"},"items":[{"sku":"TPS-001","quantity":1}]},{"id":1041,"status":"open","total":49.0,"customer":{"name":"Ada Lovelace","city":"London"},"items":[{"sku":"TPS-001","quantity":2}]}]}"#;

/// The shop's answer: a status, a body and how long it takes.
fn answer(request: &str, body: &str) -> (&'static str, String, u64) {
    let order = |id: u32, status: &str| {
        format!(r#"{{"id":{id},"status":"{status}","sku":"TPS-001","quantity":1,"total":24.5}}"#)
    };
    let route = request.split('?').next().unwrap_or_default();
    match route {
        "POST /login" => ("200 OK", r#"{"token":"demo-token"}"#.into(), 120),
        "GET /orders" => ("200 OK", ORDERS.into(), 180),
        "GET /orders/1043" => ("200 OK", order(1043, "open"), 245),
        "POST /orders" => {
            let sent: serde_json::Value = serde_json::from_str(body).unwrap();
            let quantity = sent["quantity"].as_u64().unwrap();
            let total = 24.5 * f64::from(u32::try_from(quantity).unwrap());
            let text = format!(
                r#"{{"id":1044,"status":"open","sku":{},"quantity":{quantity},"total":{total}}}"#,
                sent["sku"]
            );
            ("201 Created", text, 235)
        }
        "PATCH /orders/1042" => ("200 OK", order(1042, "shipped"), 270),
        "DELETE /orders/1041" => ("204 No Content", String::new(), 150),
        "GET /products" => (
            "200 OK",
            r#"{"products":[{"sku":"TPS-001","name":"Teapot","price":24.5}]}"#.into(),
            320,
        ),
        "GET /products/TPS-001" => (
            "200 OK",
            r#"{"sku":"TPS-001","name":"Teapot","price":24.5}"#.into(),
            210,
        ),
        "PUT /products/TPS-001/price" => ("200 OK", r#"{"price":24.5}"#.into(), 145),
        "GET /health" => ("200 OK", r#"{"status":"up"}"#.into(), 50),
        "GET /openapi.json" => ("404 Not Found", String::new(), 50),
        other => panic!("the shop has no {other}"),
    }
}

fn reply(mut stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let (mut first, mut length) = (String::new(), 0);
    reader.read_line(&mut first).unwrap();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let Some((request, _)) = first.rsplit_once(' ') else {
        return;
    };
    let (status, text, delay) = answer(request, &String::from_utf8(body).unwrap());
    std::thread::sleep(Duration::from_millis(delay));
    let mut head = format!("HTTP/1.1 {status}\r\n");
    if !text.is_empty() {
        head.push_str("Content-Type: application/json\r\n");
    }
    write!(
        head,
        "Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{text}",
        text.len()
    )
    .unwrap();
    stream.write_all(head.as_bytes()).unwrap();
}

/// Serves the shop, each request on a thread of its own.
fn shop() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            std::thread::spawn(move || {
                // A picture must never show a request that failed for this.
                let stream = stream.unwrap();
                let done = std::panic::catch_unwind(|| reply(stream));
                if done.is_err() {
                    std::process::abort();
                }
            });
        }
    });
    port
}

/// Writes the collection to `~/code/shop-api` in a home of its own, committed.
fn sample(home: &Path) -> PathBuf {
    let root = home.join("code/shop-api");
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    for (path, text) in FILES {
        write(path, text);
    }
    write("openapi.yaml", SPEC);
    let port = shop();
    for (name, color) in [
        ("Local", "#4caf7a"),
        ("Staging", "#d97706"),
        ("Production", "#dc2626"),
    ] {
        write(
            &format!("environments/{name}.butter"),
            &format!(
                r#"color = "{color}"

vars = [
  {{ name = "baseUrl", value = "http://localhost:{port}" }},
  {{ name = "email", value = "ada@example.com" }},
  {{ name = "password", value = "demo" }},
  {{ name = "sku", value = "TPS-001" }},
]
"#
            ),
        );
    }
    // The requests are in step with the spec, their own values kept.
    let changes = || {
        let spec = Specification::read(&root.join("openapi.yaml")).unwrap();
        Changes::of(&Collection::open(&root).unwrap(), Path::new(""), &spec).unwrap()
    };
    let first = changes();
    let choices: Vec<_> = first.list.iter().map(Change::default_choice).collect();
    first
        .apply(&Collection::open(&root).unwrap(), &choices)
        .unwrap();
    assert!(changes().list.is_empty(), "{:?}", changes().list);
    git(&root, &["init", "-q", "-b", "main"]);
    commit(&root, "Add the shop's requests");
    root
}

fn commit(root: &Path, message: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", message]);
}

fn git(root: &Path, args: &[&str]) {
    let done = std::process::Command::new("git")
        .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}: {done:?}");
}

/// A window with the collection open, and the frames kept of it.
struct Stage {
    cx: HeadlessAppContext,
    window: WindowHandle<Root>,
    /// Each frame with how long it is shown.
    frames: Vec<(RgbaImage, Duration)>,
}

impl Stage {
    /// Opens the request at `path` in the Local environment.
    fn open(root: &Path, path: &str, appearance: Appearance, scale: f32) -> Self {
        let mut recent = crate::recent::Recent::load();
        recent.add(root, "Shop API");
        recent.set_environment(root, Some("Local"));
        recent.save().unwrap();

        let text = Arc::new(gpui_renderer_wgpu::CosmicTextSystem::new("Inter"));
        let mut cx = HeadlessAppContext::with_platform(
            text,
            Arc::new(crate::assets::Assets),
            gpui_platform::current_headless_renderer,
        );
        // Requests are answered from threads of their own.
        cx.allow_parking();
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::assets::load_fonts(cx).unwrap();
            crate::theme::init(cx).unwrap();
            crate::actions::init(cx);
            crate::vim_mode::init(false, cx);
            // The pictures stay when the version changes, so they have none.
            crate::updates::pretend("", crate::updates::Status::Unknown, cx);
        });
        let path = root.join(path);
        let window = cx
            .open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
                let mut settings = Settings::default();
                settings.appearance = appearance;
                settings.motion = crate::settings::Motion::Reduced;
                let view = cx.new(|cx| {
                    crate::workspace::Workspace::new(settings, None, Some(path), window, cx)
                });
                cx.new(|cx| Root::new(view, window, cx))
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(window.into(), scale);
        let mut stage = Self {
            cx,
            window,
            frames: Vec::new(),
        };
        stage.wait(1200);
        stage
    }

    /// Lets the app work for some real time.
    fn wait(&mut self, millis: u64) {
        let end = Instant::now() + Duration::from_millis(millis);
        while Instant::now() < end {
            self.cx.run_until_parked();
            self.cx.advance_clock(Duration::from_millis(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        self.cx.run_until_parked();
    }

    fn act(&mut self, action: impl gpui::Action) {
        self.cx
            .update_window(self.window.into(), |_, window, cx| {
                window.dispatch_action(Box::new(action), cx);
            })
            .unwrap();
        self.wait(60);
    }

    /// Reads the files again: tests don't watch them.
    fn reload(&mut self) {
        self.cx
            .update_window(self.window.into(), |root, window, cx| {
                let root = root.downcast::<Root>().unwrap();
                let view = root.read(cx).view().clone();
                let workspace = view.downcast::<crate::workspace::Workspace>().unwrap();
                workspace.update(cx, |workspace, cx| workspace.reload(window, cx));
            })
            .unwrap();
        self.wait(700);
    }

    fn keys(&mut self, keys: &'static str) {
        for key in keys.split(' ') {
            let key = gpui::Keystroke::parse(key).unwrap();
            self.cx
                .update_window(self.window.into(), |_, window, cx| {
                    window.dispatch_keystroke(key, cx);
                })
                .unwrap();
            self.wait(40);
        }
    }

    fn click(&mut self, x: f32, y: f32) {
        let position = point(px(x), px(y));
        self.cx
            .update_window(self.window.into(), |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                    }),
                    cx,
                );
            })
            .unwrap();
        self.wait(60);
    }

    /// Drags with the mouse, in steps as a hand does.
    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        let at = |part: f32| {
            let along = |from: f32, to: f32| px(from + (to - from) * part);
            point(along(from.0, to.0), along(from.1, to.1))
        };
        let button = MouseButton::Left;
        let modifiers = Modifiers::default();
        let mut events = vec![PlatformInput::MouseDown(MouseDownEvent {
            button,
            position: at(0.0),
            modifiers,
            click_count: 1,
            first_mouse: false,
        })];
        for part in [0.2, 0.6, 1.0] {
            events.push(PlatformInput::MouseMove(gpui::MouseMoveEvent {
                position: at(part),
                pressed_button: Some(button),
                modifiers,
            }));
        }
        events.push(PlatformInput::MouseUp(MouseUpEvent {
            button,
            position: at(1.0),
            modifiers,
            click_count: 1,
        }));
        for event in events {
            self.cx
                .update_window(self.window.into(), |_, window, cx| {
                    window.dispatch_event(event, cx);
                })
                .unwrap();
            self.wait(40);
        }
    }

    fn picture(&mut self) -> RgbaImage {
        self.cx.capture_screenshot(self.window.into()).unwrap()
    }

    /// Draws until what follows a frame has, such as the line under a tab
    /// that became wider.
    fn settle(&mut self) {
        for _ in 0..40 {
            self.picture();
            self.cx
                .update_window(self.window.into(), |_, window, cx| {
                    window.simulate_next_frame(cx);
                })
                .unwrap();
            self.wait(16);
        }
    }

    /// Keeps what the window shows as a frame of the recording.
    fn hold(&mut self, millis: u64) {
        let picture = self.picture();
        self.frames.push((picture, Duration::from_millis(millis)));
    }

    /// Records what happens during `millis`, about ten times a second.
    fn film(&mut self, millis: u64) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(millis) {
            let picture = self.picture();
            let shown = Instant::now();
            self.wait(80);
            self.frames.push((picture, shown.elapsed()));
        }
    }

    /// Types `text`, a frame for each key.
    fn type_keys(&mut self, keys: &'static str) {
        for key in keys.split(' ') {
            self.keys(key);
            self.hold(110);
        }
    }

    /// Writes the frames and their list, for `ffmpeg -f concat`.
    fn save_frames(&self, dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        let mut list = String::from("ffconcat version 1.0\n");
        let mut shown = String::new();
        for (i, (image, duration)) in self.frames.iter().enumerate() {
            // One that looks like the last only makes that one longer.
            if i == 0 || image.as_raw() != self.frames[i - 1].0.as_raw() {
                shown = format!("{i:03}.png");
                image.save(dir.join(&shown)).unwrap();
            }
            writeln!(list, "file {shown}\nduration {:.3}", duration.as_secs_f32()).unwrap();
        }
        // The list's last duration counts only with a file after it.
        writeln!(list, "file {shown}").unwrap();
        std::fs::write(dir.join("frames.txt"), list).unwrap();
    }
}

/// Rounds the window's corners and draws its edge, as a desktop does.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "pixels and colours are small and positive"
)]
fn round(mut image: RgbaImage, edge: Rgba<u8>) -> RgbaImage {
    const RADIUS: f32 = 24.0;
    const LINE: f32 = 2.0;
    let blend = |under: u8, over: u8, amount: f32| {
        (f32::from(under) + (f32::from(over) - f32::from(under)) * amount).round() as u8
    };
    let (width, height) = (image.width() as f32, image.height() as f32);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        // How far inside the rounded edge the pixel is.
        let from = |at: u32, length: f32| {
            let at = at as f32 + 0.5;
            RADIUS - at.min(length - at)
        };
        let (dx, dy) = (from(x, width), from(y, height));
        let inside = if dx > 0.0 && dy > 0.0 {
            RADIUS - dx.hypot(dy)
        } else {
            RADIUS - dx.max(dy)
        };
        let line = (LINE + 0.5 - inside).clamp(0.0, 1.0);
        for channel in 0..3 {
            pixel[channel] = blend(pixel[channel], edge[channel], line);
        }
        pixel[3] = ((inside + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    image
}

/// Saves a picture as small as it gets: these are kept in Git.
fn save_small(image: &RgbaImage, path: &Path) {
    let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let encoder = PngEncoder::new_with_quality(file, CompressionType::Best, FilterType::Adaptive);
    image.write_with_encoder(encoder).unwrap();
}

/// The sample collection in a home of its own, and the folder for pictures.
fn prepare() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    crate::paths::use_test_home(home.path());
    let root = sample(home.path());
    let dir = super::out_dir().join("docs");
    std::fs::create_dir_all(&dir).unwrap();
    (home, root, dir)
}

/// Examples of two requests, for the mock server to answer with.
const EXAMPLES: [(&str, &str); 2] = [
    (
        "orders/get-order.examples.toml",
        r#"[[example]]
name = "Paid order"

[example.request]
method = "GET"
url = "{{baseUrl}}/orders/1042"

[example.response]
status = 200

[example.response.body]
type = "json"
content = '{"id":1042,"status":"paid","total":24.5}'
"#,
    ),
    (
        "orders/create-order.examples.toml",
        r#"[[example]]
name = "Created"

[example.request]
method = "POST"
url = "{{baseUrl}}/orders"

[example.response]
status = 201

[example.response.body]
type = "json"
content = '{"id":1044,"status":"open","total":73.5}'

[[example]]
name = "Out of stock"

[example.request]
method = "POST"
url = "{{baseUrl}}/orders"

[example.response]
status = 409

[example.response.body]
type = "json"
content = '''
{
  "error": "out_of_stock",
  "message": "Only 2 of TPS-001 are left",
  "available": 2
}
'''
"#,
    ),
];

/// Sends a request to the mock server, as an app would.
fn ask(method: &str, path: &str) {
    let port = butter_core::mock::server::PORT;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.0\r\nHost: localhost\r\n\r\n"
    )
    .unwrap();
    stream.read_to_end(&mut Vec::new()).unwrap();
}

/// Renders `mock-….png`, one after the other as both use the same port.
#[test]
#[ignore = "renders pictures for docs/images; run it with `make docs-images`"]
fn docs_images_mock() {
    let (_home, root, dir) = prepare();
    for (path, text) in EXAMPLES {
        std::fs::write(root.join(path), text).unwrap();
    }
    commit(&root, "Add examples");
    let mut local = LocalSettings::load(&root).unwrap();
    let mut settings = local.mock_server().clone();
    settings.answers.insert(
        "orders/create-order.butter".to_owned(),
        Choice::Example("Out of stock".to_owned()),
    );
    local.set_mock_server(settings);
    local.save(&root).unwrap();
    for (name, appearance, edge) in [
        ("light", Appearance::Light, LIGHT_EDGE),
        ("dark", Appearance::Dark, DARK_EDGE),
    ] {
        let mut stage = Stage::open(&root, "orders/get-order.butter", appearance, 2.0);
        stage.act(actions::ShowMockServer);
        stage.act(actions::ToggleMockServer);
        stage.wait(900);
        // Closes the message that it started.
        stage.click(1164.0, 685.0);
        for (method, path) in [
            ("POST", "/login"),
            ("GET", "/products"),
            ("GET", "/orders?status=open"),
            ("GET", "/orders/1042"),
            ("POST", "/orders"),
        ] {
            ask(method, path);
            stage.wait(40);
        }
        // Until no row stands out any more.
        stage.wait(1500);
        stage.click(1000.0, 191.0);
        stage.wait(300);
        save_small(
            &round(stage.picture(), edge),
            &dir.join(format!("mock-{name}.png")),
        );
        stage.act(actions::ToggleMockServer);
        stage.wait(300);
    }
}

/// The color of the window's edge in the pictures.
const LIGHT_EDGE: Rgba<u8> = Rgba([221, 217, 207, 255]);
const DARK_EDGE: Rgba<u8> = Rgba([62, 59, 69, 255]);

/// Renders `main-….png` and `tests-….png`.
fn pictures(name: &str, appearance: Appearance, edge: Rgba<u8>) {
    let (_home, root, dir) = prepare();
    let mut stage = Stage::open(&root, "authentication/log-in.butter", appearance, 2.0);
    stage.act(actions::FocusSidebar);
    stage.keys("down down enter");
    stage.act(actions::SendRequest);
    stage.wait(700);
    stage.act(actions::FocusSidebar);
    save_small(
        &round(stage.picture(), edge),
        &dir.join(format!("main-{name}.png")),
    );

    let mut stage = Stage::open(&root, "orders/create-order.butter", appearance, 2.0);
    stage.act(actions::ShowTests);
    stage.act(actions::SendRequest);
    stage.wait(900);
    stage.act(actions::ShowTestResults);
    stage.act(actions::FocusSidebar);
    save_small(
        &round(stage.picture(), edge),
        &dir.join(format!("tests-{name}.png")),
    );
}

#[test]
#[ignore = "renders pictures for docs/images; run it with `make docs-images`"]
fn docs_images_light() {
    pictures("light", Appearance::Light, LIGHT_EDGE);
}

#[test]
#[ignore = "renders pictures for docs/images; run it with `make docs-images`"]
fn docs_images_dark() {
    pictures("dark", Appearance::Dark, DARK_EDGE);
}

/// Renders the frames of `demo.gif`.
#[test]
#[ignore = "renders frames for docs/images; run it with `make docs-images`"]
fn docs_images_demo() {
    let (_home, root, dir) = prepare();
    let mut stage = Stage::open(&root, "authentication/log-in.butter", Appearance::Dark, 1.0);
    stage.act(actions::ShowBody);
    stage.act(actions::SendRequest);
    stage.wait(600);
    stage.act(actions::FocusSidebar);
    stage.hold(1100);
    for _ in 0..4 {
        stage.keys("down");
        stage.hold(180);
    }
    stage.keys("enter");
    stage.act(actions::ShowBody);
    stage.hold(900);
    // After TPS-001, on the body's second line.
    stage.click(420.0, 248.0);
    stage.keys("end left left");
    stage.hold(400);
    stage.type_keys("backspace backspace backspace backspace backspace backspace backspace");
    stage.type_keys("{ { s k");
    stage.wait(300);
    stage.hold(1100);
    stage.keys("enter");
    stage.hold(900);
    stage.act(actions::SendRequest);
    stage.film(500);
    stage.hold(1500);
    stage.act(actions::ShowTestResults);
    stage.hold(1900);
    stage.act(actions::SaveRequest);
    stage.wait(700);
    stage.hold(700);
    stage.act(actions::ShowGitPanel);
    stage.wait(700);
    stage.hold(2600);
    // The requests in Orders, but for the one that cancels.
    stage.act(actions::FocusSidebar);
    stage.keys("up up");
    stage.hold(250);
    for _ in 0..3 {
        stage.keys("shift-down");
        stage.hold(220);
    }
    stage.keys("ctrl-enter");
    stage.film(700);
    stage.hold(2600);
    // A newer spec arrives: one operation more, and changed parameters.
    let newer = changed(
        &longer_spec(false),
        &[
            ("default: 20", "default: 50"),
            (
                "        - { name: cursor,",
                "        - { name: currency, in: query, schema: { type: string } }\n        - { name: cursor,",
            ),
        ],
    );
    std::fs::write(root.join("openapi.yaml"), newer).unwrap();
    stage.reload();
    stage.hold(1500);
    stage.act(actions::ShowApiSpec);
    stage.wait(700);
    stage.click(CHANGES.0, CHANGES.1);
    stage.wait(300);
    stage.hold(1700);
    stage.click(420.0, 264.0);
    stage.hold(2600);
    stage.click(APPLY.0, APPLY.1);
    stage.wait(900);
    stage.hold(2300);
    // Closes the message, which would cover the run.
    stage.click(774.0, 78.0);
    stage.wait(300);
    stage.act(actions::RunCollection);
    stage.wait(300);
    stage.hold(700);
    stage.act(actions::RunCollection);
    stage.film(2600);
    stage.hold(2800);
    stage.save_frames(&dir.join("demo"));
}

/// Renders the Git panel and a request's commits, with their lists as they
/// start, dragged wider, and in a narrow window.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn git_lists() {
    let (_home, root, dir) = prepare();
    let file = root.join("orders/create-order.butter");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("TPS-001", "TPS-002")).unwrap();
    for (name, appearance) in [("light", Appearance::Light), ("dark", Appearance::Dark)] {
        let mut stage = Stage::open(&root, "orders/create-order.butter", appearance, 2.0);
        let save = |stage: &mut Stage, what: &str| {
            stage.wait(300);
            let path = dir.join(format!("git-{what}-{name}.png"));
            save_small(&stage.picture(), &path);
        };
        stage.act(actions::GitHistory);
        stage.wait(700);
        save(&mut stage, "commits");
        stage.act(actions::ShowGitPanel);
        stage.wait(700);
        save(&mut stage, "changes");
        stage.drag((580.0, 500.0), (700.0, 500.0));
        save(&mut stage, "dragged");
        // For the next ones to start as usual.
        let sizes = crate::paths::state_dir().unwrap().join("layout.json");
        std::fs::remove_file(sizes).unwrap();
        // As in a window of 686 by 429.
        for _ in 0..4 {
            stage.act(actions::ZoomIn);
        }
        save(&mut stage, "narrow");
    }
}

/// Renders a response that differs from the API spec, and its Tests view.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn api_spec_check() {
    const DIFFERENT: &str = r"openapi: 3.0.3
info: { title: Shop, version: '1' }
paths:
  /orders/{id}:
    get:
      responses:
        '200':
          description: OK
          content:
            application/json:
              schema:
                type: object
                required: [currency]
                properties:
                  status: { type: string, enum: [paid, shipped] }
                  total: { type: string }
";
    let (_home, root, dir) = prepare();
    std::fs::write(root.join("openapi.yaml"), DIFFERENT).unwrap();
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let mut stage = Stage::open(&root, "orders/get-order.butter", appearance, 2.0);
        stage.act(actions::SendRequest);
        stage.wait(900);
        let keep = |stage: &mut Stage, what: &str| {
            let path = dir.join(format!("api-spec-{what}-{name}.png"));
            save_small(&stage.picture(), &path);
            println!("{}", path.display());
        };
        stage
            .cx
            .update_window(stage.window.into(), |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseMove(gpui::MouseMoveEvent {
                        position: point(px(870.0), px(258.0)),
                        ..gpui::MouseMoveEvent::default()
                    }),
                    cx,
                );
            })
            .unwrap();
        stage.wait(900);
        keep(&mut stage, "body");
        stage.act(actions::ShowTestResults);
        stage.wait(200);
        keep(&mut stage, "tests");
    }
}

/// Gives the collection's first two environments a copy of the API spec each,
/// which differ.
fn two_specs(root: &Path) {
    use butter_core::specification::address::{address, follow};

    std::fs::write(
        root.join("collection.butter"),
        changed(FILES[0].1, &[("openapi.yaml", "{{baseUrl}}/openapi.json")]),
    )
    .unwrap();
    let collection = Collection::open(root).unwrap();
    let names: Vec<&str> = collection
        .environments
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    let other = r"openapi: 3.0.3
info: { title: Shop, version: '2.4' }
paths:
  /orders/{id}:
    get:
      parameters:
        - { name: id, in: path, required: true, schema: { type: string, maxLength: 4 } }
        - { name: currency, in: query, required: true, schema: { type: string } }
      responses:
        '200':
          description: OK
          content:
            application/json:
              schema: { type: object, properties: { total: { type: string } } }
  /health: { get: { responses: { '200': { description: OK } } } }
";
    for (name, text) in names.iter().zip([SPEC, other]) {
        address(&collection, std::path::Path::new(""))
            .unwrap()
            .save(&collection, Some(name), text)
            .unwrap();
    }
    follow(&collection, std::path::Path::new(""), names[0]).unwrap();
}

/// Renders how a response compares with the API spec of another environment:
/// the menu that chooses it, what differs, and the tab's count.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn api_spec_elsewhere() {
    /// Where the menu's button and its first environment are.
    const MENU: (f32, f32) = (1143.0, 391.0);
    const FIRST: (f32, f32) = (1080.0, 428.0);

    let (_home, root, dir) = prepare();
    two_specs(&root);
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let _ = std::fs::remove_file(root.join(".butter/local.json"));
        let mut stage = Stage::open(&root, "orders/get-order.butter", appearance, 2.0);
        let keep = |stage: &mut Stage, what: &str| {
            let path = dir.join(format!("api-spec-elsewhere-{what}-{name}.png"));
            save_small(&stage.picture(), &path);
            println!("{}", path.display());
        };
        stage.act(actions::SendRequest);
        stage.wait(900);
        stage.act(actions::ShowTestResults);
        stage.wait(300);
        keep(&mut stage, "none");
        stage.click(MENU.0, MENU.1);
        stage.wait(300);
        keep(&mut stage, "menu");
        stage.click(FIRST.0, FIRST.1);
        stage.wait(900);
        stage.settle();
        keep(&mut stage, "differs");
    }
}

/// Renders requests sent together, and a run, compared with the API spec of
/// another environment.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn api_spec_elsewhere_several() {
    let (_home, root, dir) = prepare();
    two_specs(&root);
    let other = Collection::open(&root).unwrap().environments[1]
        .name
        .clone();
    let mut local = butter_core::local::LocalSettings::load(&root).unwrap();
    local.set_several_also_check(&other, true);
    local.save(&root).unwrap();
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let mut stage = Stage::open(&root, "orders/get-order.butter", appearance, 2.0);
        let keep = |stage: &mut Stage, what: &str| {
            let path = dir.join(format!("api-spec-several-{what}-{name}.png"));
            save_small(&stage.picture(), &path);
            println!("{}", path.display());
        };
        stage.act(actions::FocusSidebar);
        stage.keys("up");
        stage.keys("shift-down");
        stage.keys("shift-down");
        stage.keys("ctrl-enter");
        stage.wait(1500);
        stage.keys("down");
        stage.act(actions::ShowTestResults);
        stage.wait(300);
        stage.settle();
        keep(&mut stage, "together");
        stage.act(actions::FocusSidebar);
        stage.keys("up");
        stage.keys("shift-down");
        stage.keys("ctrl-enter");
        stage.wait(1500);
        keep(&mut stage, "pair");
        stage.act(actions::RunCollection);
        stage.wait(300);
        stage.act(actions::RunCollection);
        stage.wait(3500);
        stage.keys("home down down");
        stage.wait(500);
        stage.settle();
        keep(&mut stage, "run");
    }
}

/// Renders the API spec's tab: its operations, an example, a request that
/// is missing, and the file gone.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn api_spec_tab() {
    let (_home, root, dir) = prepare();
    let spec = root.join("openapi.yaml");
    std::fs::write(&spec, longer_spec(true)).unwrap();
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let mut stage = Stage::open(&root, "orders/get-order.butter", appearance, 2.0);
        let keep = |stage: &mut Stage, what: &str| {
            let path = dir.join(format!("api-spec-tab-{what}-{name}.png"));
            save_small(&stage.picture(), &path);
            println!("{}", path.display());
        };
        stage.act(actions::ShowApiSpec);
        stage.wait(900);
        keep(&mut stage, "operations");
        stage.keys("down");
        stage.wait(300);
        keep(&mut stage, "body");
        stage.keys("end");
        stage.wait(300);
        keep(&mut stage, "add");
        let away = root.join("away.yaml");
        std::fs::rename(&spec, &away).unwrap();
        stage.act(actions::CloseTab);
        stage.act(actions::ShowApiSpec);
        stage.wait(900);
        keep(&mut stage, "missing");
        std::fs::rename(&away, &spec).unwrap();
    }
}

/// Renders the mock server's tab: stopped, running with requests it got, its
/// settings, and a port in use.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn mock_server_tab() {
    /// Where the settings button and the newest request are.
    const SETTINGS: (f32, f32) = (1176.0, 107.0);
    const NEWEST: (f32, f32) = (1000.0, 196.0);
    /// "Add request…", and the answer of "Get order".
    const ADD: (f32, f32) = (800.0, 562.0);
    const ANSWER: (f32, f32) = (630.0, 252.0);
    /// The switch beside the address.
    const SEND_HERE: (f32, f32) = (590.0, 107.0);

    let (_home, root, dir) = prepare();
    std::fs::write(root.join("openapi.yaml"), longer_spec(true)).unwrap();
    let port = butter_core::mock::server::PORT;
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let mut stage = Stage::open(&root, "orders/get-order.butter", appearance, 2.0);
        let keep = |stage: &mut Stage, what: &str| {
            let path = dir.join(format!("mock-server-{what}-{name}.png"));
            save_small(&stage.picture(), &path);
            println!("{}", path.display());
        };
        stage.act(actions::ShowMockServer);
        stage.wait(900);
        keep(&mut stage, "stopped");
        stage.act(actions::ToggleMockServer);
        stage.wait(900);
        keep(&mut stage, "started");
        for path in ["/orders", "/orders/1042", "/order", "/health"] {
            ask("GET", path);
        }
        stage.wait(500);
        keep(&mut stage, "running");
        stage.keys("down down down");
        stage.wait(300);
        keep(&mut stage, "body");
        stage.click(NEWEST.0, NEWEST.1);
        stage.keys("down");
        stage.wait(300);
        keep(&mut stage, "no-match");
        // The button in the answer below.
        stage.click(ADD.0, ADD.1);
        stage.wait(500);
        keep(&mut stage, "add");
        stage.keys("escape");
        stage.wait(400);
        stage.click(ANSWER.0, ANSWER.1);
        stage.wait(300);
        keep(&mut stage, "menu");
        stage.keys("down down down enter");
        stage.wait(400);
        keep(&mut stage, "chosen");
        stage.click(SETTINGS.0, SETTINGS.1);
        stage.wait(400);
        keep(&mut stage, "settings");
        stage.keys("escape");
        stage.click(SEND_HERE.0, SEND_HERE.1);
        stage.wait(300);
        keep(&mut stage, "sent-to");
        stage.act(actions::ChooseEnvironment);
        stage.wait(300);
        keep(&mut stage, "environment");
        stage.keys("escape");
        stage.act(actions::CloseTab);
        stage.act(actions::SendRequest);
        stage.wait(900);
        keep(&mut stage, "response");
        stage.act(actions::ShowMockServer);
        stage.wait(300);
        stage.act(actions::ToggleMockServer);
        stage.wait(300);
        let other = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        stage.act(actions::ToggleMockServer);
        stage.wait(900);
        keep(&mut stage, "busy");
        drop(other);
    }
}

/// Renders the API spec's tab of a collection that has none: a file, then
/// an address.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn api_spec_add() {
    /// Where **Address** is.
    const ADDRESS: (f32, f32) = (750.0, 398.0);

    let (_home, root, dir) = prepare();
    let link = "specification = \"openapi.yaml\"\n";
    std::fs::write(
        root.join("collection.butter"),
        changed(FILES[0].1, &[(link, "")]),
    )
    .unwrap();
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let mut stage = Stage::open(&root, "orders/get-order.butter", appearance, 2.0);
        let keep = |stage: &mut Stage, what: &str| {
            let path = dir.join(format!("api-spec-add-{what}-{name}.png"));
            save_small(&stage.picture(), &path);
            println!("{}", path.display());
        };
        stage.wait(900);
        keep(&mut stage, "row");
        stage.act(actions::ShowApiSpec);
        stage.wait(900);
        keep(&mut stage, "file");
        stage.click(ADDRESS.0, ADDRESS.1);
        stage.wait(300);
        keep(&mut stage, "address");
    }
}

/// Renders the API spec's tab when the spec comes from an address: its
/// environments, a sync that failed, before the first sync, and importing
/// from one.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn api_spec_address() {
    use butter_core::specification::address::{address, follow};

    /// Where the Source tab and the Sync button are.
    const SOURCE: (f32, f32) = (375.0, 143.0);
    const SYNC: (f32, f32) = (1149.0, 103.0);

    let (_home, root, dir) = prepare();
    std::fs::write(
        root.join("collection.butter"),
        changed(FILES[0].1, &[("openapi.yaml", "{{baseUrl}}/openapi.json")]),
    )
    .unwrap();
    let mut stage = Stage::open(&root, "orders/get-order.butter", Appearance::Dark, 2.0);
    stage.act(actions::ShowApiSpec);
    stage.wait(900);
    save_small(
        &stage.picture(),
        &dir.join("api-spec-address-first-dark.png"),
    );
    drop(stage);

    let collection = Collection::open(&root).unwrap();
    let names: Vec<String> = collection
        .environments
        .iter()
        .map(|e| e.name.clone())
        .collect();
    for name in &names[..names.len().min(2)] {
        address(&collection, std::path::Path::new(""))
            .unwrap()
            .save(&collection, Some(name), SPEC)
            .unwrap();
    }
    follow(&collection, std::path::Path::new(""), &names[0]).unwrap();
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let mut stage = Stage::open(&root, "orders/get-order.butter", appearance, 2.0);
        let keep = |stage: &mut Stage, what: &str| {
            let path = dir.join(format!("api-spec-address-{what}-{name}.png"));
            save_small(&stage.picture(), &path);
            println!("{}", path.display());
        };
        stage.act(actions::ShowApiSpec);
        stage.wait(900);
        keep(&mut stage, "operations");
        stage.click(SOURCE.0, SOURCE.1);
        stage.wait(300);
        keep(&mut stage, "source");
        stage.click(SYNC.0, SYNC.1);
        stage.wait(900);
        keep(&mut stage, "problem");
        stage.act(actions::ImportFile);
        stage.wait(500);
        keep(&mut stage, "import");
    }
}

/// Renders the API specs of two environments beside each other: an operation
/// that differs, one that moved, one that is gone, what only breaks callers,
/// and an environment without a spec.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn api_spec_compare() {
    use butter_core::specification::address::{address, follow};

    /// Where the Compare tab, the second filter and the first environment
    /// are.
    const COMPARE: (f32, f32) = (524.0, 143.0);
    const BREAKS: (f32, f32) = (1120.0, 184.0);
    const FROM: (f32, f32) = (330.0, 184.0);
    /// The last environment of its menu, which has no spec.
    const STAGING: (f32, f32) = (322.0, 263.0);
    const LIST: f32 = 420.0;

    let (_home, root, dir) = prepare();
    std::fs::write(
        root.join("collection.butter"),
        changed(FILES[0].1, &[("openapi.yaml", "{{baseUrl}}/openapi.json")]),
    )
    .unwrap();
    let collection = Collection::open(&root).unwrap();
    let names: Vec<String> = collection
        .environments
        .iter()
        .map(|e| e.name.clone())
        .collect();
    let now = changed(
        SPEC,
        &[
            ("default: 20", "default: 50"),
            ("  /health:", "  /status:"),
            ("Update price", "Return an order"),
            ("updatePrice", "returnOrder"),
            (
                "  /products/{sku}/price:\n    put:",
                "  /returns:\n    post:",
            ),
            (
                "        - { name: sku, in: path, required: true, schema: { type: string } }\n",
                "        - { name: reason, in: query, schema: { type: string } }\n",
            ),
        ],
    );
    for (name, text) in names.iter().zip([now.as_str(), SPEC]) {
        address(&collection, std::path::Path::new(""))
            .unwrap()
            .save(&collection, Some(name), text)
            .unwrap();
    }
    follow(&collection, std::path::Path::new(""), &names[0]).unwrap();
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let mut stage = Stage::open(&root, "orders/get-order.butter", appearance, 2.0);
        let keep = |stage: &mut Stage, what: &str| {
            let path = dir.join(format!("api-spec-compare-{what}-{name}.png"));
            save_small(&stage.picture(), &path);
            println!("{}", path.display());
        };
        stage.act(actions::ShowApiSpec);
        stage.wait(900);
        stage.click(COMPARE.0, COMPARE.1);
        stage.wait(900);
        keep(&mut stage, "different");
        stage.click(LIST, 248.0);
        stage.keys("down");
        stage.wait(300);
        keep(&mut stage, "second");
        stage.keys("end");
        stage.wait(300);
        keep(&mut stage, "last");
        stage.click(BREAKS.0, BREAKS.1);
        stage.wait(300);
        keep(&mut stage, "breaks");
        stage.click(FROM.0, FROM.1);
        stage.wait(300);
        keep(&mut stage, "menu");
        stage.click(STAGING.0, STAGING.1);
        stage.wait(500);
        keep(&mut stage, "not-synced");
    }
}

/// Renders what changed in an API spec: a value the user edited too, a new
/// request, one that is gone, and nothing left to do.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn api_spec_changes() {
    /// Where the first row of the list would be, without its headings.
    const LIST: f32 = 420.0;

    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let (_home, root, dir) = prepare();
        let now = changed(
            SPEC,
            &[
                ("default: 20", "default: 50"),
                ("  /health:", "  /status:"),
                (
                    "  /products/{sku}/price:\n    put:",
                    "  /returns:\n    post:",
                ),
                ("Update price", "Return an order"),
                ("updatePrice", "returnOrder"),
                (
                    "        - { name: sku, in: path, required: true, schema: { type: string } }\n",
                    "        - { name: reason, in: query, schema: { type: string } }\n",
                ),
            ],
        );
        std::fs::write(root.join("openapi.yaml"), now).unwrap();
        let mut stage = Stage::open(&root, "orders/get-order.butter", appearance, 2.0);
        let keep = |stage: &mut Stage, what: &str| {
            let path = dir.join(format!("api-spec-changes-{what}-{name}.png"));
            save_small(&stage.picture(), &path);
            println!("{}", path.display());
        };
        stage.act(actions::ShowApiSpec);
        stage.wait(900);
        stage.click(CHANGES.0, CHANGES.1);
        stage.wait(400);
        keep(&mut stage, "new");
        for (ix, what) in [(3.0, "edited"), (4.0, "moved"), (6.0, "removed")] {
            stage.click(LIST, 176.0 + 28.0 * ix);
            stage.wait(300);
            keep(&mut stage, what);
        }
        stage.click(APPLY.0, APPLY.1);
        stage.wait(900);
        keep(&mut stage, "done");
    }
}

/// Renders the window zoomed out and in, a small one zoomed in, and the
/// setting.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn zoom() {
    let (_home, root, dir) = prepare();
    let mut stage = Stage::open(&root, "orders/create-order.butter", Appearance::Dark, 2.0);
    stage.act(actions::SendRequest);
    stage.wait(900);
    let keep = |stage: &mut Stage, what: &str| {
        let path = dir.join(format!("zoom-{what}.png"));
        save_small(&stage.picture(), &path);
        println!("{}", path.display());
    };
    stage.keys("ctrl-- ctrl-- ctrl--");
    keep(&mut stage, "75");
    stage.keys("ctrl-alt-0 ctrl-+ ctrl-+ ctrl-+");
    keep(&mut stage, "150");
    stage.keys("ctrl-+ ctrl-+");
    keep(&mut stage, "200");
    stage.keys("ctrl-alt-0 ctrl-+ ctrl-+ ctrl-,");
    stage.wait(300);
    keep(&mut stage, "settings");
}

/// Renders the window in every theme that comes with Butter, and the choice
/// of them in the settings.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn every_theme() {
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let (_home, root, dir) = prepare();
        let mut stage = Stage::open(&root, "orders/create-order.butter", appearance, 1.0);
        stage.act(actions::SendRequest);
        stage.wait(900);
        let themes: Vec<String> = stage.cx.update(|cx| {
            let families = crate::theme::families(cx).iter();
            families.map(|family| family.name.to_string()).collect()
        });
        for theme in &themes {
            stage
                .cx
                .update_window(stage.window.into(), |_, window, cx| {
                    assert!(crate::theme::select(theme, cx));
                    crate::theme::apply(appearance, window, cx);
                })
                .unwrap();
            stage.wait(200);
            let path = dir.join(format!("theme-{}-{name}.png", theme.to_lowercase()));
            save_small(&stage.picture(), &path);
            println!("{}", path.display());
        }
        stage.keys("ctrl-,");
        stage.wait(300);
        let path = dir.join(format!("theme-settings-{name}.png"));
        save_small(&stage.picture(), &path);
        println!("{}", path.display());
    }
}
