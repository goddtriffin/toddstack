//! The template site, as a library: `main` and the tests build the one
//! [`WebServer`] this returns, so what the tests drive is what production
//! serves.

use webserver_base::analytics::{AnalyticsConfig, ENV_SENTRY_BROWSER_DSN};
use webserver_base::env;
use webserver_base::templates::{
    BaseTemplateData, Fallback, GoddtriffinParams, PageTemplateData, ThemeColor,
};
use webserver_base::webserver::{FrontendParams, Pages, WebServer, WebServerError};

/// The Sentry release for this site, `<site>-server@<version>`.
///
/// Every site runs this one crate, so `CARGO_PKG_NAME` would name them all
/// `template-web-server` and Sentry could not tell their deploys apart. The
/// site comes from `TWS_RELEASE_NAME` when set, else from `project`: lowercased,
/// every run of other characters becoming one `-` (`Scribble Jump` becomes
/// `scribble-jump`). The version is this crate's own, so bump it with every
/// change. The browser reports the same string, with `-browser` in place of
/// `-server`.
#[must_use]
pub fn release(project: &str, name: Option<&str>) -> String {
    let site: String = name.map_or_else(|| slug(project), slug);
    format!("{site}-server@{}", env!("CARGO_PKG_VERSION"))
}

/// The release `main` hands to `bootstrap_with_release`, read before
/// [`Settings::from_env`] runs. Falls back to the crate name if `TWS_PROJECT`
/// is unset, which `Settings::from_env` then reports properly.
#[must_use]
pub fn release_from_env() -> String {
    match env::required("TWS_PROJECT") {
        Ok(project) => release(&project, env::optional(ENV_RELEASE_NAME).as_deref()),
        Err(_) => format!("{}@{}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")),
    }
}

/// The optional override for the site part of the release.
pub const ENV_RELEASE_NAME: &str = "TWS_RELEASE_NAME";

fn slug(text: &str) -> String {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<&str>>()
        .join("-")
}

/// Everything this site reads from the environment.
///
/// Plain data, so a test builds it directly rather than mutating process-wide
/// environment variables it would share with every other test.
pub struct Settings {
    /// The site's name.
    pub project: String,
    /// The default description.
    pub description: String,
    /// The site's origin, without a trailing slash.
    pub base_url: String,
    /// Which Plausible site this reports to.
    pub analytics: AnalyticsConfig,
    /// The browser Sentry DSN.
    pub sentry_browser_dsn: String,
    /// The Sentry release the server reports, from [`release`]. The browser
    /// reports the same string.
    pub release: String,
}

impl Settings {
    /// Reads `TWS_PROJECT`, `TWS_DESCRIPTION`, `TWS_BASE_URL`, optional `TWS_RELEASE_NAME` and the two
    /// frontend variables the library names.
    ///
    /// # Errors
    ///
    /// [`WebServerError::Env`] if any of them is unset or blank.
    pub fn from_env() -> Result<Self, WebServerError> {
        Ok(Self {
            project: env::required("TWS_PROJECT")?,
            description: env::required("TWS_DESCRIPTION")?,
            base_url: env::required("TWS_BASE_URL")?,
            analytics: AnalyticsConfig::from_env()?,
            sentry_browser_dsn: env::required(ENV_SENTRY_BROWSER_DSN)?,
            release: release_from_env(),
        })
    }
}

/// This site, on `server`.
///
/// Takes the server rather than building one, so `main` can pass
/// [`WebServer::from_env`] and a test can pass one with its own
/// [`root_dir`](WebServer::root_dir).
#[must_use]
pub fn web_server(server: WebServer, settings: Settings) -> WebServer {
    server.frontend(
        FrontendParams::new(
            BaseTemplateData::goddtriffin(GoddtriffinParams {
                project: settings.project,
                description: settings.description,
                base_url: settings.base_url,
                social_image: String::from("static/image/social/todo.webp"),
                theme_color: ThemeColor::light_dark("#fafafa", "#121212"),
                theme_fallback: Fallback::Dark,
                copyright_start: String::from("1998"),
                style_sheets: vec![String::from("static/stylesheet/main.css")],
                scripts: vec![],
            }),
            Pages::new()
                .static_page(PageTemplateData::new("home", "Home", "/"), ())
                .extend_images(["static/image/social/todo.webp"]),
            settings.analytics,
            settings.sentry_browser_dsn,
        )
        .with_browser_release(settings.release),
    )
}
