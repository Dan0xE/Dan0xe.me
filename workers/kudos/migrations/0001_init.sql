CREATE TABLE IF NOT EXISTS posts (
  id TEXT PRIMARY KEY,
  kudos_count INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS kudos_votes (
  post_id TEXT NOT NULL REFERENCES posts(id),
  voter_hash TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (post_id, voter_hash)
);
