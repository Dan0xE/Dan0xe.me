mod db;
mod error;
mod handlers;

use worker::*;

use crate::error::ApiError;
use crate::handlers::Handlers;

pub struct Config {
    allowed_origin: String,
    manifest_url: Option<String>,
}

impl Config {
    fn from_env(env: &Env) -> Self {
        let allowed_origin = env
            .var("ALLOWED_ORIGIN")
            .map(|v| v.to_string())
            .unwrap_or_else(|_| "https://dan0xe.me".to_string());

        let manifest_url = env
            .var("MANIFEST_URL")
            .ok()
            .map(|v| v.to_string())
            .filter(|url| !url.is_empty());

        Self {
            allowed_origin,
            manifest_url,
        }
    }

    fn cors(&self) -> Cors {
        Cors::default()
            .with_origins([self.allowed_origin.as_str()])
            .with_methods([Method::Get, Method::Post, Method::Options])
    }

    pub fn allows_origin(&self, req: &Request) -> bool {
        match req.headers().get("Origin").ok().flatten() {
            Some(origin) => origin == self.allowed_origin,
            None => false,
        }
    }

    pub async fn manifest_has_post(&self, post_id: &str) -> Result<bool> {
        let Some(manifest_url) = self.manifest_url.as_deref() else {
            return Ok(false);
        };

        let mut init = RequestInit::new();
        init.with_method(Method::Get);

        let mut cf = CfProperties::new();
        cf.cache_ttl = Some(300);
        cf.cache_everything = Some(true);
        init.with_cf_properties(cf);

        let req = Request::new_with_init(manifest_url, &init)?;
        let mut resp = Fetch::Request(req).send().await?;

        if resp.status_code() != 200 {
            return Ok(false);
        }

        let Ok(ids) = resp.json::<Vec<String>>().await else {
            return Ok(false);
        };

        Ok(ids.iter().any(|id| id == post_id))
    }
}

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    let config = Config::from_env(&env);
    let cors = config.cors();

    let resp = Router::with_data(config)
        .options("/api/kudos/:id", |_, _| {
            Ok(Response::empty()?.with_status(204))
        })
        .get_async("/api/kudos/:id", |req, ctx| async move {
            Handlers::new(&req, &ctx)
                .get()
                .await
                .or_else(ApiError::into_response)
        })
        .post_async("/api/kudos/:id", |req, ctx| async move {
            Handlers::new(&req, &ctx)
                .post()
                .await
                .or_else(ApiError::into_response)
        })
        .run(req, env)
        .await?;

    let mut resp = resp.with_cors(&cors)?;
    resp.headers_mut().set("Cache-Control", "no-store")?;
    Ok(resp)
}
