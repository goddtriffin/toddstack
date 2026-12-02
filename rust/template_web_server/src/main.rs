use template_web_server::{Settings, release_from_env, web_server};
use webserver_base::webserver::{WebServer, WebServerError, bootstrap_with_release};

fn main() -> Result<(), WebServerError> {
    // Not `bootstrap!`: that names the release after this crate, which every
    // site shares. `release_from_env` names the site.
    bootstrap_with_release(&release_from_env(), |shutdown| async move {
        web_server(WebServer::from_env()?, Settings::from_env()?)
            .run(shutdown)
            .await
    })
}
