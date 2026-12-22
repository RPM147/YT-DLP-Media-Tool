//! WebView2 supplies native File objects alongside a DOM drop message. Only
//! return their paths to the originating main webview. Commands validate them.
//!
//! The message must be a string. wry registers its handler first and fails on
//! anything else, and WebView2 then never calls the handler below.
use tauri::{AppHandle, Emitter, EventTarget, Manager};
use webview2_com::{
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2File, ICoreWebView2ObjectCollectionView,
        ICoreWebView2WebMessageReceivedEventArgs, ICoreWebView2WebMessageReceivedEventArgs2,
    },
    WebMessageReceivedEventHandler, take_pwstr,
};
use windows_core::{Interface, PWSTR};

#[derive(Clone, serde::Serialize)]
struct DropReply {
    id: u64,
    paths: Vec<String>,
}

fn drop_id(message: &str) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_str(message).ok()?;
    if value.get("type")?.as_str()? != "rpm-file-drop" {
        return None;
    }
    value.get("id")?.as_u64()
}

fn paths(objects: &ICoreWebView2ObjectCollectionView, count: u32) -> Option<Vec<String>> {
    // SAFETY: all COM calls stay on the WebView thread. Each returned COM
    // string is transferred to take_pwstr exactly once.
    unsafe {
        if count > 200 {
            return None;
        }
        (0..count)
            .map(|index| {
                let file: ICoreWebView2File = objects.GetValueAtIndex(index).ok()?.cast().ok()?;
                let mut path = PWSTR::null();
                file.Path(&mut path).ok()?;
                let path = take_pwstr(path);
                (!path.is_empty()).then_some(path)
            })
            .collect()
    }
}

fn handle_message(app: &AppHandle, args: ICoreWebView2WebMessageReceivedEventArgs) {
    // Skip ordinary IPC before copying or parsing its message.
    let Ok(args2) = args.cast::<ICoreWebView2WebMessageReceivedEventArgs2>() else {
        return;
    };
    // SAFETY: args is live for this WebMessageReceived callback.
    let Ok(objects) = (unsafe { args2.AdditionalObjects() }) else {
        return;
    };
    let mut count = 0;
    if unsafe { objects.Count(&mut count) }.is_err() || count == 0 {
        return;
    }
    let mut message = PWSTR::null();
    if unsafe { args.TryGetWebMessageAsString(&mut message) }.is_err() {
        return;
    }
    let Some(id) = drop_id(&take_pwstr(message)) else {
        return;
    };
    let paths = paths(&objects, count).unwrap_or_default();
    let _ = app.emit_to(
        EventTarget::webview("main"),
        "rpm-file-paths",
        DropReply { id, paths },
    );
}

pub fn register(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        eprintln!("File drop unavailable: main webview not found");
        return;
    };
    let app = app.clone();
    if let Err(error) = window.with_webview(move |webview| {
        let handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                handle_message(&app, args);
            }
            Ok(())
        }));
        // SAFETY: with_webview runs on the controller thread. WebView2 holds
        // the handler for this webview's lifetime.
        let mut token = 0;
        let result = unsafe {
            webview
                .controller()
                .CoreWebView2()
                .and_then(|view| view.add_WebMessageReceived(&handler, &mut token))
        };
        if let Err(error) = result {
            eprintln!("File drop registration failed: {error}");
        }
    }) {
        eprintln!("File drop unavailable: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_accepts_tagged_drop_messages() {
        assert_eq!(drop_id(r#"{"type":"rpm-file-drop","id":12}"#), Some(12));
        for other in [
            r#""rpm-file-drop""#,
            r#"{"type":"other","id":12}"#,
            r#"{"type":"rpm-file-drop","id":-1}"#,
            "[]",
            "invalid",
        ] {
            assert_eq!(drop_id(other), None);
        }
    }
}
