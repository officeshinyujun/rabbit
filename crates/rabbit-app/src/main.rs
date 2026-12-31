//! `rabbit` — the macOS app, and built for wasm32 the web client
//! (`web/build.sh`).
//!
//! - `rabbit` connects to the local rabbitd (starting it if needed; see
//!   `net::daemon` for `RABBIT_DATA_DIR`, `RABBITD`).
//! - `rabbit --fixture <1-5>` shows an approved screen offline, for view work.
//! - The web client connects to the origin that served it (`web`).

#[cfg(target_arch = "wasm32")]
fn main() {
    rabbit_app::web::start();
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    native::main()
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use rabbit_app::{RabbitApp, chrome, fixtures, net::daemon::DaemonConfig};

    pub fn main() -> eframe::Result {
        let mut args = std::env::args().skip(1);
        let fixture = match (args.next().as_deref(), args.next()) {
            (Some("--fixture"), Some(n)) => match n.parse().ok().and_then(fixtures::by_number) {
                Some(fixture) => Some(fixture),
                None => {
                    eprintln!("rabbit: --fixture takes 1 to 5");
                    std::process::exit(2);
                }
            },
            (None, _) => None,
            _ => {
                eprintln!("usage: rabbit [--fixture <1-5>]");
                std::process::exit(2);
            }
        };
        let size = fixture
            .as_ref()
            .map_or([1440.0, 900.0], |f| [f.size.x, f.size.y]);
        eframe::run_native(
            "rabbit",
            eframe::NativeOptions {
                viewport: chrome::viewport(egui::ViewportBuilder::default())
                    .with_inner_size(size)
                    .with_min_inner_size([360.0, 480.0])
                    // Also the Dock icon while the app runs.
                    .with_icon(icon()),
                ..Default::default()
            },
            Box::new(move |cc| {
                ultima_egui::install(&cc.egui_ctx);
                #[cfg(target_os = "macos")]
                chrome::install(cc);
                close_on_signal(cc.egui_ctx.clone());
                Ok(Box::new(match fixture {
                    Some(fixture) => RabbitApp::fixture(fixture),
                    None => RabbitApp::connect(&cc.egui_ctx, DaemonConfig::from_env()),
                }))
            }),
        )
    }

    fn icon() -> egui::IconData {
        eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
            .expect("the bundled icon is a PNG")
    }

    /// Turns SIGTERM/SIGINT/SIGHUP into a normal window close, so `on_exit`
    /// runs and a rabbitd this app started is not left behind. A second signal
    /// exits at once.
    fn close_on_signal(ctx: egui::Context) {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        let mut signals = match signal_hook::iterator::Signals::new([SIGTERM, SIGINT, SIGHUP]) {
            Ok(signals) => signals,
            Err(error) => {
                eprintln!("rabbit: cannot watch signals: {error}");
                return;
            }
        };
        std::thread::spawn(move || {
            let mut seen = 0;
            for _ in signals.forever() {
                seen += 1;
                if seen > 1 {
                    std::process::exit(130);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx.request_repaint();
            }
        });
    }
}
