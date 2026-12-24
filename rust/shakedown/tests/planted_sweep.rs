//! `sweep` end to end against a tiny static site in the pinned Chrome: layout rules fail it, pixel changes only
//! get reported, `--pack` writes a manifest and contact sheets within 1568 px, and only local bases are accepted.

use std::path::PathBuf;
use std::process::{Command, Output};

const HEAD: &str = "<!doctype html><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>t</title><body style=\"margin:0;font:16px sans-serif\">";

struct Site {
    dir: PathBuf,
}

impl Site {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("shakedown-sweep-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("site")).unwrap();
        let site = Self { dir };
        site.page("ok.html", "<h1>Hello</h1><p>Some text.</p>");
        site.page(
            "wide.html",
            "<div style=\"width:3000px;height:20px;background:#ccc\">wide</div>",
        );
        std::fs::write(
            site.dir.join("shakedown.toml"),
            format!(
                "shakedown = \"{}\"\nproject = \"planted\"\n[server]\nstart = \"python3 -m http.server {{port}} --bind 127.0.0.1 --directory site\"\nready = \"/ok.html\"\n[devices]\nsweep = [\"phone\", \"desktop\", \"tablet-land\"]\nthemes = [\"light\", \"dark\"]\n[sweep]\nroutes = [\"/ok.html\", \"/wide.html\"]\n",
                env!("CARGO_PKG_VERSION")
            ),
        )
        .unwrap();
        site
    }

    fn page(&self, name: &str, body: &str) {
        std::fs::write(self.dir.join("site").join(name), format!("{HEAD}{body}")).unwrap();
    }

    /// A site whose first route never answers (a hanging page, not a Chrome that cannot draw), listed ahead of
    /// two that do: eight devices-by-themes shots of it come first.
    fn with_a_hanging_first_route(tag: &str) -> Self {
        let site = Self::new(tag);
        std::fs::write(
            site.dir.join("server.py"),
            "import sys, time\nfrom http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer\n\nclass H(SimpleHTTPRequestHandler):\n    def do_GET(self):\n        if self.path == '/slow.html':\n            time.sleep(3600)\n        super().do_GET()\n\n    def log_message(self, *a):\n        pass\n\nThreadingHTTPServer.daemon_threads = True\nThreadingHTTPServer(('127.0.0.1', int(sys.argv[1])), lambda *a: H(*a, directory='site')).serve_forever()\n",
        )
        .unwrap();
        site.page("slow.html", "<h1>never served</h1>");
        std::fs::write(
            site.dir.join("shakedown.toml"),
            format!(
                "shakedown = \"{}\"\nproject = \"planted\"\n[server]\nstart = \"python3 server.py {{port}}\"\nready = \"/ok.html\"\n[devices]\nsweep = [\"phone\", \"desktop\", \"tablet\", \"laptop\"]\nthemes = [\"light\", \"dark\"]\n[sweep]\nroutes = [\"/slow.html\", \"/ok.html\", \"/wide.html\"]\n",
                env!("CARGO_PKG_VERSION")
            ),
        )
        .unwrap();
        site
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with(args, &[])
    }

    fn run_with(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_shakedown"))
            .args(args)
            .envs(env.iter().copied())
            .current_dir(&self.dir)
            .output()
            .unwrap()
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn png_size(path: &std::path::Path) -> (u32, u32) {
    let b = std::fs::read(path).unwrap();
    let be = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    (be(16), be(20))
}

#[test]
fn a_page_that_scrolls_sideways_fails_the_sweep_and_the_clean_one_does_not() {
    let site = Site::new("rules");
    let o = site.run(&["sweep"]);
    let t = text(&o);
    assert_eq!(o.status.code(), Some(1), "{t}");
    assert!(
        t.contains("wide-html@phone-light: ")
            && t.contains("sideways-scroll: the page scrolls sideways"),
        "{t}"
    );
    assert!(
        !t.contains("ok-html@"),
        "the clean page has no finding: {t}"
    );
    assert!(t.contains("FAIL sweep 6 of 12 shots"), "{t}");
    assert!(
        site.dir
            .join("target/shakedown/sweep/report.html")
            .is_file()
    );
    let clean = site.run(&["sweep", "--routes", "ok-html"]);
    assert_eq!(clean.status.code(), Some(0), "{}", text(&clean));
    assert!(
        text(&clean).contains("ok sweep 6 shots"),
        "{}",
        text(&clean)
    );
}

#[test]
fn pixel_changes_are_reported_and_never_fail_and_pack_writes_the_review_pack() {
    let site = Site::new("pack");
    let first = site.run(&["sweep", "--routes", "ok-html", "--pack"]);
    assert_eq!(first.status.code(), Some(0), "{}", text(&first));
    let pack = site.dir.join("target/shakedown/review");
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(pack.join("manifest.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["shots"], 6);
    assert_eq!(
        manifest["devices"],
        serde_json::json!(["phone", "desktop", "tablet-land"])
    );
    assert_eq!(manifest["pixels_new"], 6);
    for theme in ["light", "dark"] {
        let sheet = pack.join(format!("ok-html-{theme}.png"));
        let (w, h) = png_size(&sheet);
        assert!(w.max(h) <= 1568 && w.max(h) > 700, "{theme}: {w}x{h}");
    }
    // The same page again: nothing changed.
    let again = site.run(&["sweep", "--routes", "ok-html"]);
    assert!(
        !text(&again).contains("changed against the baseline"),
        "{}",
        text(&again)
    );
    // A visible change is reported, the sweep still passes, and the pack lists it.
    site.page(
        "ok.html",
        "<h1 style=\"background:#e33\">Hello</h1><p>Some text.</p>",
    );
    let changed = site.run(&["sweep", "--routes", "ok-html", "--pack"]);
    let t = text(&changed);
    assert_eq!(changed.status.code(), Some(0), "{t}");
    assert!(t.contains("pixels: 6 changed against the baseline"), "{t}");
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(pack.join("manifest.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["pixel_changes"].as_array().unwrap().len(), 6);
    // Rebasing accepts it.
    assert_eq!(
        site.run(&["sweep", "--routes", "ok-html", "--rebase"])
            .status
            .code(),
        Some(0)
    );
    let after = site.run(&["sweep", "--routes", "ok-html"]);
    assert!(
        !text(&after).contains("changed against the baseline"),
        "{}",
        text(&after)
    );
}

#[test]
fn only_local_bases_and_known_routes_are_accepted() {
    let site = Site::new("usage");
    let o = site.run(&["sweep", "--base", "https://accounts.toddgriffin.me"]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
    assert!(
        text(&o).contains("not a local address") || text(&o).contains("only http"),
        "{}",
        text(&o)
    );
    let o = site.run(&["sweep", "--routes", "nope"]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
    assert!(text(&o).contains("unknown route"), "{}", text(&o));
}

/// Seconds a step of a shot may take here. It only has to be far below the hanging page's hour. It is long enough that a
/// healthy page on a busy machine (eight shots at once, load far above the core count: a draw measured at 5s) is not
/// timed out twice, which is the only way a healthy page fails; the 8 hanging shots time out together, so it costs
/// two limits, not sixteen.
const SHOT_TIMEOUT: &str = "20";

/// The first eight shots to finish all time out because one page never answers, not because Chrome cannot draw:
/// the frame check passes, the run carries on and the report covers the pages after it.
#[test]
fn a_hanging_page_listed_first_does_not_stop_the_run() {
    let site = Site::with_a_hanging_first_route("hang");
    let o = site.run_with(
        &["sweep"],
        &[
            ("SHAKEDOWN_PARALLEL", "8"),
            ("SHAKEDOWN_BROWSERS", "2"),
            ("SHAKEDOWN_SHOT_TIMEOUT", SHOT_TIMEOUT),
        ],
    );
    let t = text(&o);
    assert_eq!(o.status.code(), Some(1), "{t}");
    assert!(!t.contains("draws no frames"), "{t}");
    assert!(t.contains("slow-html@phone-light: page-failed"), "{t}");
    assert!(
        t.contains("wide-html@phone-light: ") && t.contains("sideways-scroll"),
        "{t}"
    );
    // A healthy page is never a failure. If a busy machine made its first try slow, the retry drew it and the run only
    // warns ("flaky: ok-html@..."): a retry never hides a flake, so that line is allowed, a failure line is not.
    assert!(
        !t.lines().any(|l| l.trim_start().starts_with("ok-html@")),
        "{t}"
    );
    assert!(t.contains("FAIL sweep 16 of 24 shots"), "{t}");
    assert!(
        site.dir
            .join("target/shakedown/sweep/report.html")
            .is_file()
    );
}
