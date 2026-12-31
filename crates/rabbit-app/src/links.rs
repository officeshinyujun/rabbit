//! The only way out to a browser. Links come from agent replies and from the
//! daemon, so only web addresses are followed: a `javascript:` link would run
//! on the web client's own origin, and natively `file:` or an app's own scheme
//! would start whatever handles it.

/// `http://` or `https://`, with nothing a browser would strip before reading
/// the scheme.
pub fn is_web(url: &str) -> bool {
    !url.chars().any(|c| c.is_control() || c.is_whitespace())
        && ["https://", "http://"].iter().any(|scheme| {
            url.len() > scheme.len()
                && url
                    .get(..scheme.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
        })
}

/// In a new tab; anything that is not [`is_web`] is ignored.
pub fn open(ctx: &egui::Context, url: &str) {
    if !is_web(url) {
        return;
    }
    // Not `ctx.open_url`: eframe leaves the new page a handle back to this one
    // (`window.opener`) and sends it our address.
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        if let Some(window) = web_sys::window() {
            // A blocked popup is the browser's to report.
            let _ =
                window.open_with_url_and_target_and_features(url, "_blank", "noopener,noreferrer");
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    ctx.open_url(egui::OpenUrl::new_tab(url));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_are_opened() {
        let web = [
            "https://figma.com/design/a?node-id=1-2",
            "HTTP://127.0.0.1:3000/",
        ];
        let other = [
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            " javascript:alert(1)",
            "java\nscript:alert(1)",
            "data:text/html,<script>1</script>",
            "file:///etc/passwd",
            "vscode://file/etc/passwd",
            "//evil.example",
            "/pair",
            "src/main.rs",
            "https:alert(1)",
            "https://",
            "",
        ];
        let ctx = egui::Context::default();
        for (urls, opened) in [(&web[..], true), (&other[..], false)] {
            for url in urls {
                assert_eq!(is_web(url), opened, "{url:?}");
                let mut out = ctx.run_ui(Default::default(), |ui| open(ui.ctx(), url));
                // Nothing paints, so the font atlas is never taken.
                out.textures_delta.clear();
                let commands = out.platform_output.commands;
                let sent = commands
                    .iter()
                    .any(|c| matches!(c, egui::OutputCommand::OpenUrl(_)));
                assert_eq!(sent, opened, "{url:?}");
            }
        }
    }
}
