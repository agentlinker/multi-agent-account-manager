#[cfg(has_local_extensions)]
#[path = "extensions_local/mod.rs"]
mod local;

pub fn register_plugins(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
  #[cfg(has_local_extensions)]
  {
    local::register_plugins(builder)
  }
  #[cfg(not(has_local_extensions))]
  {
    builder
  }
}

pub fn on_app_exit() {
  #[cfg(has_local_extensions)]
  local::on_app_exit();
}
