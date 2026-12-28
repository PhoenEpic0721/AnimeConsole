//! Native WebView2 preview of the application's own content. Only --verify
//! creates this directory, and no path is ever supplied by web content.
#![allow(unsafe_code)]
use std::{path::Path, sync::mpsc, time::Duration};
use tauri::WebviewWindow;
use webview2_com::{
    CapturePreviewCompletedHandler,
    Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
};
use windows::{Win32::UI::Shell::SHCreateStreamOnFileEx, core::HSTRING};
pub(super) async fn capture(win: WebviewWindow, dir: &Path, name: &str) -> Result<(), ()> {
    if !matches!(
        name,
        "shelf"
            | "narrow"
            | "detail"
            | "activity"
            | "discovery"
            | "posters"
            | "dialog"
            | "rules"
            | "settings"
            | "updates"
            | "search"
            | "season"
            | "compact"
    ) {
        return Err(());
    }
    let file = dir.join(format!("{name}.png"));
    if file.try_exists().map_err(|_| ())? {
        return Err(());
    }
    let (tx, rx) = mpsc::channel();
    win.with_webview(move |view| {
        // SAFETY: all COM calls run on the controller's UI thread. The callback
        // holds the IStream until CapturePreview completes. STGM_FAILIFTHERE
        // leaves existing files intact. Only the result crosses the thread boundary.
        let result = (|| unsafe {
            let core = view.controller().CoreWebView2()?;
            let stream =
                SHCreateStreamOnFileEx(&HSTRING::from(file.as_os_str()), 0x11, 0x80, true, None)?;
            let keep = stream.clone();
            let tx = tx.clone();
            let handler = CapturePreviewCompletedHandler::create(Box::new(move |result| {
                drop(keep);
                let _ = tx.send(result.is_ok());
                Ok(())
            }));
            core.CapturePreview(
                COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                &stream,
                &handler,
            )
        })();
        if result.is_err() {
            let _ = tx.send(false);
        }
    })
    .map_err(|_| ())?;
    match tauri::async_runtime::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(8)))
        .await
    {
        Ok(Ok(true)) => Ok(()),
        _ => Err(()),
    }
}
