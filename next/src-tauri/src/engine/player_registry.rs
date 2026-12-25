use crate::engine::scanner::PlayerDef;

pub fn builtin_player_registry() -> Vec<PlayerDef> {
    vec![
        PlayerDef {
            process_name: "gom.exe".to_string(),
            window_title_hint: Some("GOM Player".to_string()),
        },
        PlayerDef {
            process_name: "kmplayer.exe".to_string(),
            window_title_hint: Some("KMPlayer".to_string()),
        },
        PlayerDef {
            process_name: "kodi.exe".to_string(),
            window_title_hint: Some("Kodi".to_string()),
        },
        PlayerDef {
            process_name: "mpc-be.exe".to_string(),
            window_title_hint: Some("Media Player Classic".to_string()),
        },
        PlayerDef {
            process_name: "mpc-be64.exe".to_string(),
            window_title_hint: Some("Media Player Classic".to_string()),
        },
        PlayerDef {
            process_name: "mpc-hc.exe".to_string(),
            window_title_hint: Some("Media Player Classic".to_string()),
        },
        PlayerDef {
            process_name: "mpc-hc64.exe".to_string(),
            window_title_hint: Some("Media Player Classic".to_string()),
        },
        PlayerDef {
            process_name: "mplayer2.exe".to_string(),
            window_title_hint: Some("MPlayer".to_string()),
        },
        PlayerDef {
            process_name: "mpv.exe".to_string(),
            window_title_hint: Some("mpv".to_string()),
        },
        PlayerDef {
            process_name: "mpvnet.exe".to_string(),
            window_title_hint: Some("mpv.net".to_string()),
        },
        PlayerDef {
            process_name: "potplayermini64.exe".to_string(),
            window_title_hint: Some("PotPlayer".to_string()),
        },
        PlayerDef {
            process_name: "potplayermini.exe".to_string(),
            window_title_hint: Some("PotPlayer".to_string()),
        },
        PlayerDef {
            process_name: "potplayer64.exe".to_string(),
            window_title_hint: Some("PotPlayer".to_string()),
        },
        PlayerDef {
            process_name: "potplayer.exe".to_string(),
            window_title_hint: Some("PotPlayer".to_string()),
        },
        PlayerDef {
            process_name: "smplayer.exe".to_string(),
            window_title_hint: Some("SMPlayer".to_string()),
        },
        PlayerDef {
            process_name: "vlc.exe".to_string(),
            window_title_hint: Some("VLC".to_string()),
        },
        PlayerDef {
            process_name: "wmplayer.exe".to_string(),
            window_title_hint: Some("Windows Media Player".to_string()),
        },
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn players_are_listed_under_their_real_program_names() {
        let names: Vec<String> =
            super::builtin_player_registry().into_iter().map(|p| p.process_name).collect();
        for exe in ["potplayermini64.exe", "potplayermini.exe", "mpvnet.exe", "mpc-be.exe", "mpc-be64.exe"] {
            assert!(names.iter().any(|n| n == exe), "{exe}");
        }
    }
}
