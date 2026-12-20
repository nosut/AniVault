use anivault_core::engine::scanner::{scan_active_players, PlayerDef, ScannerConfig};

#[test]
fn empty_config_returns_no_players() {
    let config = ScannerConfig {
        known_players: vec![],
    };
    let scan = scan_active_players(&config);
    assert!(scan.players.is_empty());
    assert!(
        scan.enumerated,
        "with nothing trackable, an empty result is a fact the tracker may act on"
    );
}

#[test]
fn config_accepts_player_definitions() {
    let config = ScannerConfig {
        known_players: vec![
            PlayerDef {
                process_name: "mpv.exe".to_string(),
                window_title_hint: None,
            },
        ],
    };
    assert_eq!(config.known_players.len(), 1);
}

#[test]
fn pid_enumeration_grows_the_buffer_until_every_process_fits() {
    use anivault_core::engine::scanner::enumerate_pids_with;
    // 3000 running processes: a 1024-slot buffer comes back completely full.
    let running: Vec<u32> = (1..=3000).collect();
    let mut calls = 0;
    let (pids, ok) = enumerate_pids_with(|buf: &mut [u32]| {
        calls += 1;
        let n = running.len().min(buf.len());
        buf[..n].copy_from_slice(&running[..n]);
        Some((n * std::mem::size_of::<u32>()) as u32)
    });
    assert!(ok);
    assert_eq!(pids, running, "no process is silently dropped");
    assert!(calls >= 2, "the first full buffer triggered a retry");
}

#[test]
fn pid_enumeration_reports_failure() {
    use anivault_core::engine::scanner::enumerate_pids_with;
    let (pids, ok) = enumerate_pids_with(|_buf: &mut [u32]| None);
    assert!(!ok);
    assert!(pids.is_empty());
}

mod command_line {
    use anivault_core::engine::scanner::{media_path_from_command_line, split_command_line};

    #[test]
    fn splits_quoted_and_bare_arguments() {
        assert_eq!(
            split_command_line(r#""C:\a b\mpv.exe" --fs "Y:\Anime\Show\ep 01.mkv" x"#),
            vec![r"C:\a b\mpv.exe", "--fs", r"Y:\Anime\Show\ep 01.mkv", "x"]
        );
    }

    #[test]
    fn handles_backslashes_before_quotes() {
        assert_eq!(split_command_line(r#"a "b\"c" d\\"#), vec!["a", r#"b"c"#, r"d\\"]);
        assert_eq!(split_command_line(r#""C:\dir\\" next"#), vec![r"C:\dir\", "next"]);
    }

    const EP2: &str = r"Y:\Anime\The Eminence in Shadow\Season 1\The Eminence in Shadow - S01E02 - Shadow Garden Is Born.mkv";

    fn cmd(path: &str) -> String {
        format!(r#""C:\Users\u\scoop\apps\mpv-git\current\mpv.exe" "{path}""#)
    }

    #[test]
    fn takes_the_file_when_the_title_is_an_embedded_tag() {
        // mpv shows the MKV's title tag, which names no show: the path is the
        // only way to identify what's playing.
        assert_eq!(
            media_path_from_command_line(&cmd(EP2), Some("S01E02-TTGA - mpv")).as_deref(),
            Some(EP2)
        );
    }

    #[test]
    fn takes_the_file_when_the_title_shows_the_same_file() {
        let title = "The Eminence in Shadow - S01E02 - Shadow Garden Is Born.mkv - mpv";
        assert_eq!(media_path_from_command_line(&cmd(EP2), Some(title)).as_deref(), Some(EP2));
    }

    #[test]
    fn ignores_options_and_the_executable() {
        let line = format!(r#"mpv.exe --volume=50 --title="x.mkv" "{EP2}""#);
        assert_eq!(media_path_from_command_line(&line, None).as_deref(), Some(EP2));
        assert_eq!(media_path_from_command_line(r#""C:\mpv\mpv.exe""#, None), None);
    }

    #[test]
    fn refuses_when_the_player_has_moved_to_another_file() {
        // Launched with episode 2, now showing episode 3 (playlist / autoload):
        // the command line is stale, so trust the title instead.
        let title = "The Eminence in Shadow - S01E03 - Fencer Ordinaire.mkv - mpv";
        assert_eq!(media_path_from_command_line(&cmd(EP2), Some(title)), None);
        assert_eq!(media_path_from_command_line(&cmd(EP2), Some("S01E03-TTGA - mpv")), None);
    }

    #[test]
    fn refuses_several_files_or_non_videos() {
        let ep3 = EP2.replace("S01E02", "S01E03");
        let line = format!(r#"mpv.exe "{EP2}" "{ep3}""#);
        assert_eq!(media_path_from_command_line(&line, None), None);
        assert_eq!(media_path_from_command_line(r#"mpv.exe "Y:\Anime\Show""#, None), None);
        assert_eq!(media_path_from_command_line("mpv.exe ep01.mkv", None), None, "relative paths can't be looked up");
    }
}
