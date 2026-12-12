use serde::{Deserialize, Serialize};
use worker::wasm_bindgen::JsValue;
use worker::{D1Database, Env, Result};

#[derive(Serialize)]
pub struct KudosState {
    pub count: i64,
    pub voted: bool,
}

#[derive(Deserialize)]
struct PostStateRow {
    kudos_count: i64,
    voted: i64,
}

#[derive(Deserialize)]
struct CountRow {
    kudos_count: i64,
}

pub struct KudosStore {
    db: D1Database,
}

impl KudosStore {
    pub fn from_env(env: &Env) -> Result<Self> {
        Ok(Self { db: env.d1("DB")? })
    }

    pub async fn get_state(&self, post_id: &str, voter: &str) -> Result<Option<KudosState>> {
        let row = self
            .db
            .prepare(
                "SELECT
                    p.kudos_count,
                    EXISTS(
                        SELECT 1 FROM kudos_votes v
                        WHERE v.post_id = p.id AND v.voter_hash = ?2
                    ) AS voted
                FROM posts p
                WHERE p.id = ?1",
            )
            .bind(&[post_id.into(), voter.into()])?
            .first::<PostStateRow>(None)
            .await?;

        Ok(row.map(|r| KudosState {
            count: r.kudos_count,
            voted: r.voted != 0,
        }))
    }

    pub async fn register_post(&self, post_id: &str) -> Result<()> {
        self.db
            .prepare("INSERT OR IGNORE INTO posts (id, kudos_count) VALUES (?1, 0)")
            .bind(&[post_id.into()])?
            .run()
            .await?;

        Ok(())
    }

    pub async fn record_vote(
        &self,
        post_id: &str,
        voter: &str,
        now_secs: f64,
    ) -> Result<Option<i64>> {
        let inc_stmt = self
            .db
            .prepare(
                "UPDATE posts
                SET kudos_count = kudos_count + 1
                WHERE id = ?1
                  AND NOT EXISTS (
                      SELECT 1 FROM kudos_votes
                      WHERE post_id = ?1 AND voter_hash = ?2
                  )",
            )
            .bind(&[post_id.into(), voter.into()])?;

        let vote_stmt = self
            .db
            .prepare(
                "INSERT OR IGNORE INTO kudos_votes (post_id, voter_hash, created_at)
                SELECT id, ?2, ?3 FROM posts WHERE id = ?1",
            )
            .bind(&[post_id.into(), voter.into(), JsValue::from_f64(now_secs)])?;

        let count_stmt = self
            .db
            .prepare("SELECT kudos_count FROM posts WHERE id = ?1")
            .bind(&[post_id.into()])?;

        let results = self.db.batch(vec![inc_stmt, vote_stmt, count_stmt]).await?;
        let count = results[2]
            .results::<CountRow>()?
            .into_iter()
            .next()
            .map(|r| r.kudos_count);

        Ok(count)
    }
}
