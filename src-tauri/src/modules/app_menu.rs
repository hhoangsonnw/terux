use std::io;

use tauri::{
    AppHandle, Manager, Runtime,
    menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem},
};

const GUARDED_QUIT_MENU_ID: &str = "terax.quit";
const NEW_WINDOW_MENU_ID: &str = "terax.newWindow";
const QUICK_TERMINAL_MENU_ID: &str = "terax.quickTerminal";
const QUIT_ACCELERATOR: &str = "Command+Q";

fn invalid_default_menu(message: &'static str) -> tauri::Error {
    io::Error::new(io::ErrorKind::InvalidData, message).into()
}

fn is_guarded_quit(id: &MenuId) -> bool {
    id == GUARDED_QUIT_MENU_ID
}

fn is_new_window(id: &MenuId) -> bool {
    id == NEW_WINDOW_MENU_ID
}

fn is_quick_terminal(id: &MenuId) -> bool {
    id == QUICK_TERMINAL_MENU_ID
}

pub fn build<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let menu = Menu::default(app)?;
    let top_items = menu.items()?;
    let app_menu = top_items
        .first()
        .and_then(|item| item.as_submenu().cloned())
        .ok_or_else(|| invalid_default_menu("macOS default app menu is missing"))?;
    let items = app_menu.items()?;
    let quit_index = items
        .len()
        .checked_sub(1)
        .ok_or_else(|| invalid_default_menu("macOS default app menu is empty"))?;
    let native_quit = items[quit_index]
        .as_predefined_menuitem()
        .ok_or_else(|| invalid_default_menu("macOS default Quit item is not predefined"))?;
    let quit_text = native_quit.text()?;
    if quit_text != "Quit" && !quit_text.starts_with("Quit ") {
        return Err(invalid_default_menu(
            "macOS default app menu does not end with Quit",
        ));
    }

    let guarded_quit = MenuItem::with_id(
        app,
        GUARDED_QUIT_MENU_ID,
        quit_text,
        true,
        Some(QUIT_ACCELERATOR),
    )?;
    app_menu.remove_at(quit_index)?;
    app_menu.insert(&guarded_quit, quit_index)?;

    let new_window_item = MenuItem::with_id(
        app,
        NEW_WINDOW_MENU_ID,
        "New Window",
        true,
        Some("Command+N"),
    )?;
    let quick_item = MenuItem::with_id(
        app,
        QUICK_TERMINAL_MENU_ID,
        "Toggle Quick Terminal",
        true,
        Some("Control+`"),
    )
    .or_else(|_| {
        MenuItem::with_id(
            app,
            QUICK_TERMINAL_MENU_ID,
            "Toggle Quick Terminal",
            true,
            Some("Control+Backquote"),
        )
    })
    .or_else(|_| {
        MenuItem::with_id(
            app,
            QUICK_TERMINAL_MENU_ID,
            "Toggle Quick Terminal",
            true,
            None::<&str>,
        )
    })?;
    let sep = PredefinedMenuItem::separator(app)?;

    if let Some(file_menu) = top_items.iter().find_map(|item| {
        item.as_submenu()
            .filter(|sub| sub.text().ok().as_deref() == Some("File"))
            .cloned()
    }) {
        file_menu.insert(&new_window_item, 0)?;
        file_menu.insert(&quick_item, 1)?;
        file_menu.insert(&sep, 2)?;
    } else {
        app_menu.insert(&new_window_item, quit_index)?;
        app_menu.insert(&quick_item, quit_index + 1)?;
        app_menu.insert(&sep, quit_index + 2)?;
    }

    Ok(menu)
}

pub fn handle_event<R: Runtime>(app: &AppHandle<R>, event: MenuEvent) {
    if is_new_window(event.id()) {
        if let Err(error) = crate::modules::quick_terminal::spawn_new_window(None) {
            log::error!("could not open new Terux window: {error}");
        }
        return;
    }
    if is_quick_terminal(event.id()) {
        if let Err(error) = crate::modules::quick_terminal::toggle_quick_terminal(app, None) {
            log::error!("could not toggle Quick Terminal: {error}");
        }
        return;
    }
    if !is_guarded_quit(event.id()) {
        return;
    }

    let Some(main) = app.get_webview_window("main") else {
        app.exit(0);
        return;
    };

    let _ = main.unminimize();
    let _ = main.show();
    let _ = main.set_focus();
    if let Err(error) = main.close() {
        log::error!("could not request guarded app quit: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::{
        GUARDED_QUIT_MENU_ID, NEW_WINDOW_MENU_ID, QUICK_TERMINAL_MENU_ID, is_guarded_quit,
        is_new_window, is_quick_terminal,
    };
    use tauri::menu::MenuId;

    #[test]
    fn only_guarded_quit_id_requests_window_close() {
        assert!(is_guarded_quit(&MenuId::new(GUARDED_QUIT_MENU_ID)));
        assert!(!is_guarded_quit(&MenuId::new("unrelated")));
        assert!(is_new_window(&MenuId::new(NEW_WINDOW_MENU_ID)));
        assert!(is_quick_terminal(&MenuId::new(QUICK_TERMINAL_MENU_ID)));
    }
}
