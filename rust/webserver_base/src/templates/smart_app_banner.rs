//! The Safari Smart App Banner (`<meta name="apple-itunes-app">`).

use serde::{Deserialize, Serialize};

/// A site's iOS app, advertised by Safari as a banner or App Clip card.
///
/// Declared once on [`BaseTemplateData`](super::BaseTemplateData) and emitted on
/// every page. Safari ignores the tag on other browsers and platforms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartAppBanner {
    app_id: String,
    app_clip_bundle_id: Option<String>,
    app_argument: Option<String>,
}

impl SmartAppBanner {
    /// A banner for the App Store app with this numeric id.
    #[must_use]
    pub fn new(app_id: impl Into<String>) -> Self {
        Self {
            app_id: app_id.into(),
            app_clip_bundle_id: None,
            app_argument: None,
        }
    }

    /// Adds the App Clip's bundle id, so Safari shows the App Clip card.
    #[must_use]
    pub fn with_app_clip_bundle_id(mut self, bundle_id: impl Into<String>) -> Self {
        self.app_clip_bundle_id = Some(bundle_id.into());
        self
    }

    /// Fixes `app-argument` on every page.
    ///
    /// Without this, each page passes its own canonical URL, so the app opens
    /// where the reader was; a fixed value is rarely what you want.
    #[must_use]
    pub fn with_app_argument(mut self, app_argument: impl Into<String>) -> Self {
        self.app_argument = Some(app_argument.into());
        self
    }

    /// The `content` of the meta tag for the page at `canonical_url`.
    #[must_use]
    pub fn content(&self, canonical_url: &str) -> String {
        let mut content: String = format!("app-id={}", self.app_id);
        if let Some(bundle_id) = &self.app_clip_bundle_id {
            content.push_str(&format!(", app-clip-bundle-id={bundle_id}"));
        }
        let argument: &str = self.app_argument.as_deref().unwrap_or(canonical_url);
        content.push_str(&format!(", app-argument={argument}"));
        content
    }
}

#[cfg(test)]
mod tests {
    use super::SmartAppBanner;

    #[test]
    fn the_app_argument_defaults_to_the_page_url() {
        let expected: String =
            String::from("app-id=123, app-argument=https://www.example.com/play");
        let actual: String = SmartAppBanner::new("123").content("https://www.example.com/play");
        assert_eq!(expected, actual);
    }

    #[test]
    fn the_app_clip_bundle_id_sits_between_the_id_and_the_argument() {
        let expected: String = String::from(
            "app-id=123, app-clip-bundle-id=com.example.app.Clip, app-argument=https://www.example.com/",
        );
        let actual: String = SmartAppBanner::new("123")
            .with_app_clip_bundle_id("com.example.app.Clip")
            .content("https://www.example.com/");
        assert_eq!(expected, actual);
    }

    #[test]
    fn a_fixed_app_argument_beats_the_page_url() {
        let expected: String = String::from("app-id=123, app-argument=example://home");
        let actual: String = SmartAppBanner::new("123")
            .with_app_argument("example://home")
            .content("https://www.example.com/play");
        assert_eq!(expected, actual);
    }
}
