fn main() {
    // Declaring the app's commands generates `allow-<cmd>` permissions, which
    // the runtime capability for the daemon's remote page refers to.
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "connect",
            "daemons",
            "disconnect",
            "edit_draft",
            "machine_session",
            "machine_shell",
            "open_terminal",
            "terminal_lazygit",
        ]),
    ))
    .expect("tauri build script failed");
}
