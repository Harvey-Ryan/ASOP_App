//! Build script: compiles the Windows resource (manifest, version info, app
//! icon) and declares the app's own IPC commands so each one needs an explicit
//! permission in `capabilities/`.
//!
//! The app icon is drawn here in code and written to OUT_DIR, so the repo
//! carries no image files.

use std::path::Path;

/// IPC commands the UI may be granted. Each gets `allow-<name>` / `deny-<name>`
/// permissions; a window can call only what its capability lists.
const COMMANDS: &[&str] = &[
    "get_theme",
    "set_theme",
    "auth_status",
    "sign_in_start",
    "sign_out",
    "get_presence_settings",
    "set_show_as_offline",
    "subscribe_updates",
    "list_guilds",
    "select_guild",
    "events_list",
    "event_rsvp",
    "event_unrsvp",
    "event_waitlist_join",
    "event_waitlist_leave",
    "jobs_list",
    "job_take",
    "job_leave",
    "trades_list",
    "loot_list",
    "loot_pick",
    "roles_list",
    "notices_list",
    "players_list",
    "get_alerts",
    "set_alert",
    "sos_status",
    "sos_prepare",
    "sos_send",
    "sos_update",
    "sos_cancel",
    "sos_on_my_way",
    "party_status",
    "party_create",
    "party_join",
    "party_leave",
    "party_end",
    "party_set_private",
    "party_member",
    "party_take_out",
    "party_answer",
    "reset_settings",
    "remove_app_data",
    "get_overlay",
    "set_overlay",
    "overlay_layout",
    "overlay_subscribe",
    "get_hotkeys",
    "set_hotkey",
    "overlay_drawer_close",
    "get_mining",
    "set_mining",
    "mining_pick",
    "overlay_mining",
];

fn main() {
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    let icon = Path::new(&out).join("app-icon.ico");
    std::fs::write(&icon, ico(&[16, 24, 32, 48, 64])).expect("write icon");

    let attrs = tauri_build::Attributes::new()
        .windows_attributes(tauri_build::WindowsAttributes::new().window_icon_path(&icon))
        .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS));
    tauri_build::try_build(attrs).expect("tauri-build failed");
}

/// RGBA pixels of the tray glyph at `n`x`n`: a mint ring and centre dot on a
/// navy rounded square (Toad Uplink colours from themes.css).
fn glyph(n: u32) -> Vec<[u8; 4]> {
    let (bg, fg) = ([0x06, 0x12, 0x1f, 0xff], [0x8f, 0xd1, 0x4f, 0xff]);
    let c = (n as f32 - 1.0) / 2.0;
    let s = n as f32;
    let mut px = Vec::with_capacity((n * n) as usize);
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 - c, y as f32 - c);
            let d = (dx * dx + dy * dy).sqrt();
            // Rounded-square mask.
            let r = s * 0.18;
            let (qx, qy) = ((dx.abs() - (c - r)).max(0.0), (dy.abs() - (c - r)).max(0.0));
            let inside = (qx * qx + qy * qy).sqrt() <= r;
            let ring = (d - s * 0.30).abs() <= s * 0.07;
            let dot = d <= s * 0.11;
            px.push(if !inside { [0, 0, 0, 0] } else if ring || dot { fg } else { bg });
        }
    }
    px
}

/// A multi-size .ico with 32-bit BMP entries.
fn ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&n| bmp_entry(n)).collect();
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (n, img) in sizes.iter().zip(&images) {
        out.push(*n as u8);
        out.push(*n as u8);
        out.extend_from_slice(&[0, 0]); // colours, reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bpp
        out.extend_from_slice(&(img.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += img.len() as u32;
    }
    for img in images {
        out.extend_from_slice(&img);
    }
    out
}

fn bmp_entry(n: u32) -> Vec<u8> {
    let px = glyph(n);
    let mask_row = n.div_ceil(32) * 4;
    let mut out = Vec::new();
    // BITMAPINFOHEADER; height is doubled (colour + AND mask).
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(n as i32).to_le_bytes());
    out.extend_from_slice(&(2 * n as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&(n * n * 4 + mask_row * n).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);
    // BGRA rows, bottom-up.
    for y in (0..n).rev() {
        for x in 0..n {
            let [r, g, b, a] = px[(y * n + x) as usize];
            out.extend_from_slice(&[b, g, r, a]);
        }
    }
    // AND mask, bottom-up: 1 = transparent.
    for y in (0..n).rev() {
        let mut row = vec![0u8; mask_row as usize];
        for x in 0..n {
            if px[(y * n + x) as usize][3] == 0 {
                row[(x / 8) as usize] |= 0x80 >> (x % 8);
            }
        }
        out.extend_from_slice(&row);
    }
    out
}
