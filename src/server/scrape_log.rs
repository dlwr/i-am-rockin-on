use crate::server::error::AppResult;
use sqlx::SqlitePool;

pub struct ScrapeLog {
    pool: SqlitePool,
}

#[derive(Debug, Clone)]
pub struct ScrapeRunHandle {
    pub run_id: i64,
}

impl ScrapeLog {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub async fn start(&self, source_id: &str) -> AppResult<ScrapeRunHandle> {
        let row = sqlx::query!(
            r#"INSERT INTO scrape_runs (source_id, status) VALUES (?, 'running') RETURNING id"#,
            source_id,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(ScrapeRunHandle { run_id: row.id })
    }

    pub async fn finish_success(
        &self,
        handle: &ScrapeRunHandle,
        items_added: i64,
        items_updated: i64,
    ) -> AppResult<()> {
        sqlx::query!(
            r#"UPDATE scrape_runs SET status='success',
                finished_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'),
                items_added = ?, items_updated = ?
               WHERE id = ?"#,
            items_added, items_updated, handle.run_id,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn finish_error(&self, handle: &ScrapeRunHandle, message: &str) -> AppResult<()> {
        sqlx::query!(
            r#"UPDATE scrape_runs SET status='error',
                finished_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'),
                error_message = ?
               WHERE id = ?"#,
            message, handle.run_id,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 直近の成功 run の finished_at。 成功 run が無ければ None。
    /// funkstudy の増分取得アンカーに使う（失敗 run はアンカーを進めないので、
    /// 障害期間があっても次の成功 run が自動的に広い窓で拾い直す）。
    pub async fn last_success_at(
        &self,
        source_id: &str,
    ) -> AppResult<Option<chrono::DateTime<chrono::Utc>>> {
        let row = sqlx::query!(
            r#"SELECT finished_at FROM scrape_runs
               WHERE source_id = ? AND status = 'success' AND finished_at IS NOT NULL
               ORDER BY finished_at DESC LIMIT 1"#,
            source_id,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.and_then(|r| r.finished_at).and_then(|s| {
            match chrono::DateTime::parse_from_rfc3339(&s) {
                Ok(dt) => Some(dt.with_timezone(&chrono::Utc)),
                Err(e) => {
                    tracing::warn!(finished_at = %s, error = %e, "unparseable finished_at; ignoring anchor");
                    None
                }
            }
        }))
    }

    pub async fn count(&self, source_id: &str) -> AppResult<i64> {
        let row = sqlx::query!(
            r#"SELECT COUNT(*) as "n!: i64" FROM scrape_runs WHERE source_id = ?"#,
            source_id,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(row.n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn setup() -> SqlitePool {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&pool).await.unwrap();
        pool
    }

    #[tokio::test]
    async fn start_then_success_records_counts() {
        let log = ScrapeLog::new(setup().await);
        let h = log.start("rokinon").await.unwrap();
        log.finish_success(&h, 3, 1).await.unwrap();
        assert_eq!(log.count("rokinon").await.unwrap(), 1);
    }

    #[tokio::test]
    async fn count_returns_zero_for_unknown_source() {
        let log = ScrapeLog::new(setup().await);
        assert_eq!(log.count("does-not-exist").await.unwrap(), 0);
    }

    #[tokio::test]
    async fn last_success_at_returns_none_when_no_success_runs() {
        let pool = setup().await;
        let log = ScrapeLog::new(pool);
        let h = log.start("funkstudy").await.unwrap();
        log.finish_error(&h, "boom").await.unwrap();
        assert_eq!(log.last_success_at("funkstudy").await.unwrap(), None);
    }

    #[tokio::test]
    async fn last_success_at_returns_latest_success_for_the_source_only() {
        let pool = setup().await;
        // success 3 件（順不同 insert）+ より新しい error + 他ソースの新しい success。
        // error と他ソースは無視され、 funkstudy success の最大値が返ること。
        for (source, status, finished) in [
            ("funkstudy", "success", "2026-07-01T22:00:00.000Z"),
            ("funkstudy", "success", "2026-07-03T22:00:00.000Z"),
            ("funkstudy", "success", "2026-07-02T22:00:00.000Z"),
            ("funkstudy", "error", "2026-07-10T22:00:00.000Z"),
            ("rokinon", "success", "2026-07-12T19:00:00.000Z"),
        ] {
            sqlx::query("INSERT INTO scrape_runs (source_id, status, finished_at) VALUES (?, ?, ?)")
                .bind(source)
                .bind(status)
                .bind(finished)
                .execute(&pool)
                .await
                .unwrap();
        }
        let log = ScrapeLog::new(pool);
        let got = log.last_success_at("funkstudy").await.unwrap().unwrap();
        assert_eq!(
            got,
            "2026-07-03T22:00:00Z".parse::<chrono::DateTime<chrono::Utc>>().unwrap()
        );
    }
}
