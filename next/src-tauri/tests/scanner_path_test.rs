use anivault_core::engine::scanner::{scan_active_players, PlayerDef, ScannerConfig};

/// A player with no window or media file on its command line falls back to its
/// own path, which must be a normal one ("C:\\...").
#[test]
fn a_running_program_is_found_by_name_with_its_normal_path() {
    let exe = std::env::current_exe().unwrap();
    let config = ScannerConfig {
        known_players: vec![PlayerDef {
            process_name: exe.file_name().unwrap().to_string_lossy().to_uppercase(),
            window_title_hint: None,
        }],
    };
    let scan = scan_active_players(&config);
    assert!(scan.enumerated);
    let path = scan.players[0].file_path.clone().unwrap();
    assert_eq!(path.to_lowercase(), exe.to_string_lossy().to_lowercase());
}
