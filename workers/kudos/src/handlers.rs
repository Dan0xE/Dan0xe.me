use hmac::{Hmac, Mac};
use sha2::Sha256;
use worker::{Date, Request, Response, Result, RouteContext};

use crate::db::{KudosState, KudosStore};
use crate::error::{ApiError, ApiResult};
use crate::Config;

type HmacSha256 = Hmac<Sha256>;

pub struct PostId<'a>(&'a str);

impl<'a> PostId<'a> {
    pub fn parse(raw: &'a str) -> ApiResult<Self> {
        let valid = !raw.is_empty()
            && raw.len() <= 64
            && raw
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');

        if !valid {
            return Err(ApiError::InvalidPostId);
        }

        Ok(Self(raw))
    }

    pub fn as_str(&self) -> &'a str {
        self.0
    }
}

pub struct Handlers<'a> {
    req: &'a Request,
    ctx: &'a RouteContext<Config>,
}

impl<'a> Handlers<'a> {
    pub fn new(req: &'a Request, ctx: &'a RouteContext<Config>) -> Self {
        Self { req, ctx }
    }

    pub async fn get(&self) -> ApiResult<Response> {
        let post_id = self.post_id()?;
        let store = KudosStore::from_env(&self.ctx.env)?;
        let voter = self.voter_hash(&post_id)?;

        let state = match store.get_state(post_id.as_str(), &voter).await? {
            Some(state) => state,
            None => {
                if !self.ctx.data.manifest_has_post(post_id.as_str()).await? {
                    return Err(ApiError::UnknownPost);
                }

                store.register_post(post_id.as_str()).await?;
                KudosState {
                    count: 0,
                    voted: false,
                }
            }
        };

        Ok(Response::from_json(&state)?)
    }

    pub async fn post(&self) -> ApiResult<Response> {
        if !self.ctx.data.allows_origin(self.req) {
            return Err(ApiError::ForbiddenOrigin);
        }

        let post_id = self.post_id()?;
        let store = KudosStore::from_env(&self.ctx.env)?;
        let voter = self.voter_hash(&post_id)?;
        let now_secs = (Date::now().as_millis() / 1000) as f64;

        let Some(count) = store
            .record_vote(post_id.as_str(), &voter, now_secs)
            .await?
        else {
            return Err(ApiError::UnknownPost);
        };

        let state = KudosState { count, voted: true };
        Ok(Response::from_json(&state)?)
    }

    fn post_id(&self) -> ApiResult<PostId<'_>> {
        let raw = self.ctx.param("id").map(String::as_str).unwrap_or("");
        PostId::parse(raw)
    }

    fn voter_hash(&self, post_id: &PostId<'_>) -> Result<String> {
        let secret = self.ctx.env.secret("KUDOS_SECRET")?.to_string();
        let ip = self
            .req
            .headers()
            .get("CF-Connecting-IP")
            .ok()
            .flatten()
            .unwrap_or_else(|| "local".to_string());

        let mut mac =
            HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
        mac.update(format!("{}|{ip}", post_id.as_str()).as_bytes());
        Ok(hex::encode(mac.finalize().into_bytes()))
    }
}
