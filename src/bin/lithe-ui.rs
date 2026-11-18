use {
    eframe::egui,
    lithe_proxy::{bootstrap, config::Config},
    std::path::PathBuf,
};

fn main() -> eframe::Result<()> {
    // The proxy's persist writers and reload watcher run on a tokio runtime;
    // hold it for the app's lifetime so spawned tasks keep running.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to start tokio runtime");
    let _guard = runtime.enter();

    let config_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("config.json"));
    let config = Config::load(&config_path).expect("failed to load config");

    let boot = bootstrap::build_state(&config).expect("failed to build state");
    bootstrap::spawn_reload(boot.state.0.clone(), config_path);

    let options = eframe::NativeOptions::default();
    eframe::run_native(
        "Lithe UI",
        options,
        Box::new(move |_cc| Ok(Box::new(LitheApp::new(boot, runtime)))),
    )
}

struct LitheApp {
    _boot:    bootstrap::Bootstrapped,
    _runtime: tokio::runtime::Runtime,
}

impl LitheApp {
    fn new(boot: bootstrap::Bootstrapped, runtime: tokio::runtime::Runtime) -> Self {
        Self {
            _boot:    boot,
            _runtime: runtime,
        }
    }
}

impl eframe::App for LitheApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Lithe UI");
            ui.label("Proxy running in-process.");
        });
    }
}
