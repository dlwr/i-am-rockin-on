# 残タスク

このセッション（〜2026-05-09）でやり残したものの記録。最終 PR レビューで指摘された v1.5 4項目（per-article エラー許容 / fetch_and_extract 一貫化 / graceful shutdown / health endpoint）と Spotify URI / Bandcamp 正規化 / RSS 切替は実施済み。以下は未着手。

## Selector セッション（2026-05-15〜2026-05-17）の引き継ぎ

ホームに `Selector` ボタン (DJ メタファー = レゲエ・サウンドシステムの選盤者) を追加。 直近 30 日で dedup group 単位の `MIN(created_at)` が window 内のアルバムからランダム 1 枚を抜く `pick_recent_addition` を CTE + json_group_array で実装、 SelectorCard / SelectorCardView / `selector()` server fn / SelectorSlot+SelectorPick コンポーネントまで通して PR #30 で merge 済み。

CI 側で sqlx-cli cache が `sqlx` だけ保存して `cargo-sqlx` が抜けてた事故も並行で修正 (PR #30 内に同居)。 旧 cache 失効まで一回 cargo install が走る。

追加で 2026-05-17 に Selector pick カードへ「記事」ボタンを追加 (PR #32)。 AlbumCard 側にあった `SourceLink` を SelectorCard に共用し、 `pick_recent_addition` も SQL の json_object に source_url を載せて dedup group 全ソースを返すよう拡張。 SelectorPick で AlbumGrid と同じ SourceMenu を Spotify/YouTube の隣に並べた。 sqlx offline metadata の再生成漏れで CI 1 回 fail。

同日 2026-05-17 に mobile (375px 想定) で SourceMenu の dropdown が (a) 画面外にはみ出る (b) sibling card の下に潜る、 の 2 問題を修正 (PR #34)。 root cause は (a) `<details>` 基準の `right-0` anchor で flex-wrap 折り返し時に viewport を越える、 (b) `.tilt-cycle` の transform で各 card が独自 stacking context を作るので dropdown の `z-10` が DOM 順で負ける、 の 2 つ。 修正は card に `relative` を付けて dropdown の containing block を card に揃え、 `has-[details[open]]:z-20` で開いている card の stacking を持ち上げ、 mobile の `min-w` を 8rem に下げて 320px 幅も担保。 Playwright で Aldous を multi-source + youtube_url にする seed と `boundingBox` / `elementsFromPoint` 検証を追加 (red→green 確認済み)。

2026-06-05 に Selector を created_at ベースから featured_at ベースへ移行 (PR #48)。 発端は「2月公開の European Sun が Selector で 2026-06-01 と表示される」報告。 調査の結果これは bug ではなく、 カードが `MIN(created_at)`（うちが拾った日）を表示していたためで、 featured_at 自体は 2/12 で正しかった（created_at が偶然 6/1）。 対応は 2 つ: (1) 表示を `head.featured_at`（記事公開日のうち最新）に変えてホームのグリッドと揃えた、 (2) 絞り込みも `MIN(created_at) >= now-30d` → `MAX(featured_at) >= 今日-1ヶ月` に変更（dedup group は最新 feature が窓内なら含む向きに反転）。 実態と合わなくなった `pick_recent_addition` を `pick_recent_feature` にリネーム。 SQL を変えたので `.sqlx` を CI 固定の sqlx-cli ^0.8（ローカルは 0.9 だったので 0.8.6 を入れ直し）で再生成し、 差分は当該クエリ 1 件のみ・`cargo sqlx prepare --check` で確認。 視覚テストの `tests/visual/seed.sql` は固定日付 (2026-05-01〜) のままだと新フィルタで全行が窓外に落ち「記事」 affordance テスト (home.spec.ts:50) が空ピックで fail したため、 featured_at を `date('now','-N days')` の相対日付（最古でも -23 日）に変更（固定日付の aging flake も同時に解消）。 本番デプロイ後、 villagerrr「Carousel」(featured_at=2026-06-01) が Selector に出ること・European Sun が窓外で除外されることを実機確認。 副作用: featured_at が 1 ヶ月より古いアルバムは Selector に出なくなる。 教訓: ①「表示が変」報告はまず表示元フィールドの取り違え（featured_at vs created_at）を疑う ②SQL を変えたら `.sqlx` 再生成必須、 生成は CI 固定バージョンの sqlx-cli で（version drift だと全 12 ファイル churn する） ③相対日付に依存するロジックのテスト seed は固定日付でなく `date('now')` 相対にする（さもないと実行日が進むと窓外で flake）。

### 低優先度

- [ ] **ローカル macOS で `cargo leptos build` が失敗**
  - `mio 1.2.0` の wasm32 ターゲット不具合。 Cargo.lock 変更なしの状態で発生
  - SSR バイナリは普通に動く (`cargo build --features ssr` OK)。 CI (Linux) も通る
  - 場所: Cargo.lock の mio 行。 関連 issue: mio が wasm32 を将来サポートする方針かどうかチェック
  - 対処候補: mio を patch で固定するか、 別の I/O ライブラリへ替える話。 hobby 規模で実害は dev 体験のみなので低優先

- [ ] **Selector 「もう一度」 で同じアルバムが連続で出る可能性**
  - v1 では許容と spec で明記。 履歴 (LocalStorage か Cookie) 入れる時に対処
  - 体感で気になり始めたら検討

### 気づき・注意点（実装ノート）

- **`tests/visual/home.spec.ts` は pixel-diff スナップショットではない**。 grid-template-columns のトークン数と要素 count + aspect-ratio で layout を verify している。 UI 追加で header 部の DOM が増えても、 grid 兄弟要素が増えない限り既存テストはそのまま通る
- **CTE 共有不可**: `pick_recent_feature`（旧 `pick_recent_addition`）と `list_recent_albums` の `keyed` CTE は同じ dedup_key 正規化を持つが、 `sqlx::query!` マクロのため Rust 側で共有化できない。 双方にコメントを置いてある (同期注意)
- **コンポーネント名と domain 型の衝突**: `SelectorCard` は domain 型 (`crate::domain::selector_card`) でも使うため、 Leptos コンポーネント側は `SelectorPick` に分離した。 似た構図が来たら最初から component 側を別名で切るのが正解
- **CI cache の罠**: 「`cargo cmd` で使う subcommand binary は `cargo-cmd` だけど、 cache path に `cmd` だけ書いてた」 という事故。 cargo の subcommand resolution を意識した cache 設計が必要

## Pitchfork ＋ カードマージセッション（2026-05-10）の引き継ぎ

Pitchfork ソース追加（スコア 8.0+ 直近 90 日）、 同一アルバムの Rokinon＋Pitchfork カードマージ、 Spotify 未配信アルバムの skip までデプロイ済み（PR #1, #2）。 以下は残り。

### 中優先度

- [x] **Pitchfork レビューページ実機 HTML を fixture に保存** — Aldous Harding "Train on the Island" のレビューを `tests/fixtures/pitchfork/realistic_full.html` に保存し、 4 つの extract 関数を一発で食わせる regression test を追加。 fixture 更新方法 (`curl -A '<UA>' …`) を test コメントに残した（PR #17）

- [x] **Spotify Search のクエリエスケープ** — `sanitize_query_value` で `"` と `\` を除去してから field filter に渡す。 wiremock で「サニタイズ後のクエリと厳密一致」を検証する test 追加（PR #8）

- [ ] **Spotify が同一アルバムを別 ID で返す時の merge 戦略**
  - dedup key は `spotify_url` 完全一致が第一候補。 Rokinon と Pitchfork で別エディション（deluxe / 通常）に当たって別 spotify_url が返ると、 同一作品が 2 カードに分かれる
  - 頻度未測定。 v1 では artist+album normalized で fallback dedup できとるが、 両方とも spotify_url 持っとる場合に fallback は効かん
  - 検討: spotify_url を normalize（`?si=` 落とす、 異 ID は許容するなど）／ または別軸の identity（MusicBrainz Release Group ID 等）

### 低優先度

- [ ] **`track_name` フィールドが unused**
  - PR #2 で resolver が track 検索 fallback を廃止したため、 `Recommendation.track_name` / `NewRecommendation.track_name` は常に None。 将来 track 単位ソースが入るまで dead field
  - 場所: `src/domain/recommendation.rs`、 migration
  - 対処（YAGNI）: 今は触らず。 トラック単位の媒体追加時に再評価

- [x] **`pipeline で Spotify resolver が Err を返す時の skip テスト** — wiremock で `/search` に 500 を返すモックを仕込んで、 candidate 1 件に対し `items_added=0` / `items_skipped=1` となることを確認。 mutation で regression を捕捉できることも確認（PR #14）

- [ ] **`pitchfork_max_pages` のページネーション拡張**
  - 既定 3 ページで直近 90 日カバーできとるか未測定。 もし足りんかったら increment、 多すぎなら scrape 時間短縮可
  - 場所: `src/server/adapter/pitchfork.rs::list_candidates`
  - 対処: 3 ページ目末尾の publish_date を見て決める

### 気づき・注意点（実装ノート）

- **Pitchfork JSON の正規パス** は `__PRELOADED_STATE__.transformed.review.headerProps.{musicRating, artists, dangerousHed}`。 regex で navigate すると `headerProps.artists[0].genres[0].node.name`（ジャンル）を artist 名と誤マッチする事故あり。 必ず `serde_json::Value::pointer` で取る
- **Spotify resolver は album 一致のみ**。 `track_name` 更新パスも残っとるが、 現状は届かない（resolver が常に None track_name 返す）
- **dedup の key 優先順は spotify_url > 正規化 artist+album**。 PR #2 以降は全保存行が spotify_url 持つので、 実質 spotify_url のみで dedup される。 fallback path は残しとるが unreachable に近い
- **prod DB 直接掃除**: 仕様変更で過去データが invalid になった場合は `flyctl ssh console -C "sqlite3 /data/app.db 'DELETE FROM recommendations WHERE …'"` で消す。 既存 PR の場合 9 件削除した

## ZINE リデザインセッション（〜2026-05-10）の引き継ぎ

ZINE リデザイン（spec / plan は `docs/superpowers/2026-05-09-zine-*.md`）と Tailwind v4 導入は本番デプロイ済み。以下が残り。

### 中優先度

- [x] **PR ベース開発フローへ移行** — `.github/workflows/ci.yml` で `cargo test --features ssr` / `cargo leptos build` / `cargo sqlx prepare --check` を main 向け push と PR で回す（PR #3）。 `main` の保護ブランチ化は GitHub UI 側の作業として follow-up（下記参照）

- [x] **空状態 UI** — `AlbumGrid` 冒頭で `items.is_empty()` 分岐を入れて「まだ推しが集まっとらんずら」案内を出す（PR #16）。 本番 DB は常時データありなので browser 視覚確認は未実施

- [x] **ジャケ画像の alt テキスト** — 純粋関数 `image_alt(artist, album)` で "Artist - Album" / album 無しの時は "Artist" のみ。 末尾ダッシュ防止と空白 trim を含めユニットテスト 3 件で網羅（PR #15）

### 低優先度

- [ ] **ファビコン・OGP 画像の更新**
  - ZINE デザインに合うアイコン／OGP がまだ無い（あるいは旧デザイン依拠）。SNS シェア時の見栄えに影響
  - 場所: `assets/`、`<head>` への `<link rel="icon">` / `<meta property="og:*">` 追加

- [ ] **本番でジャケなしレコードの実機確認**
  - dev DB を直接編集して動作は確認済みじゃが、本番は全件 Spotify マッチ済みのため未踏。次に Spotify miss 出た時に画面崩れんか確認

### 気づき・注意点（実装ノート）

- **cargo-leptos 0.3.6 のデフォルト Tailwind は v4**（v3 ではない）。v4 は CSS-first 設定 (`@theme` ブロック) が標準で、JS config (`tailwind.config.js`) は実質無視される。バージョン上げる時は v3→v4 とは別の互換性確認が要る
- **v4 のブレイクポイントは `@media (width >= 600px)` range syntax**。Chrome 104+/Firefox 102+/Safari 16.4+ 必須。古い Safari ユーザを切る判断はしとらんが、現状は問題なし
- **`--breakpoint-sm: initial;` で v4 デフォルト（sm/md/lg/xl/2xl）を封じとる**。今後 utility 増やす時にハマる可能性。封じとる事実は `style/tailwind.css` 冒頭で明示
- **`@source "./src/**/*.rs"` で .rs を検出対象に明示追加**しとる。動的にクラス名組み立てる場面が出たら safelist が要る（今は静的のみ）
- **SQLite WAL モード**: `cp app.db` でバックアップ・復元する時、WAL 内の変更が反映され続けて期待通りに戻らんことがある。`sqlite3 .backup` か WAL チェックポイント後にコピーするのが正解
- **CSS バンドルサイズ**: 旧 `main.css` 1.2KB → 新 `tailwind.css` ビルド後 15.5KB。本番では gzip が効く想定で実害は無いが、定期的に出力サイズ眺める習慣をつけたほうがええ
- **Docker image サイズ**: Tailwind 入れても 39MB 据え置き（cargo-leptos が tailwindcss バイナリをビルド時にだけ使うため、ランタイム image には含まれん）

### スコープ外として保留

- **ダークモード対応** — クラフト紙質感が `prefers-color-scheme: dark` と相性悪いけぇ、対応するなら別デザインの ZINE「夜版」を切るレベルの作業。今回はやらん

## 中優先度（運用上、いずれ噛む）

- [x] **`main` を保護ブランチ化** — `gh api PUT /repos/.../branches/main/protection` で classic branch protection を設定。 `Require PR` (reviews=0) ＋ `Require status checks` (`ci`) ＋ `strict`（PR は最新 main と up-to-date 必須）。 `enforce_admins=false` なので緊急時は dlwr が UI 側で bypass 可

- [x] **CI 上の cargo-leptos / sqlx-cli インストールキャッシュ** — `actions/cache@v4` で `~/.cargo/bin/sqlx`（key: `bin-sqlx-<os>-v0.8`）と `~/.cargo/bin/cargo-leptos`（key: `bin-leptos-<os>-v0.3.6`）を個別キャッシュ。 hit 時は install step ごと skip。 7m6s → 54s（PR #5）

- [x] **スクレイプで 0件抽出時の警告** — `should_warn_zero_items(candidates_count, added, updated)` を pure fn で切り、 候補 5 超 ＆ 追加更新 0 件で `tracing::error!` を発火。 閾値境界をユニットテストで網羅（PR #9）

- [ ] **SQLite バックアップ自動化**
  - 現状 fly volume の単一スナップショット（fly が標準で日次取得）以外なし。
  - 対処候補: `litestream` で S3/R2 へ継続レプリケーション、または cron で `sqlite3 .backup` → 外部ストレージ転送
  - リスク: volume 障害時の RPO が大きい（最悪1日分のデータ消失）

- [x] **`/readyz` を `/healthz` と分離** — `db_ready(&pool)` で `SELECT 1` を打つ `/readyz` を新設。 alive / closed の両ケースを in-memory pool でテスト。 fly check は引き続き `/healthz`（PR #11）

- [x] **main マージ時の auto-deploy (CD) 設定** — `.github/workflows/deploy.yml` で `workflow_run` トリガ（CI が main で success の時のみ発火） ＋ `flyctl deploy --remote-only` ＋ `FLY_API_TOKEN` secret。 `concurrency=deploy-main` ＋ `cancel-in-progress=false` で連続 merge も順番に処理。 初回 deploy（v7、 PR #24 マージ自身がトリガ）で疎通確認済（PR #24）
  - 残課題: docs-only の merge でも deploy が走る（コード変更が無ければ実害は再起動コストのみ）。 `paths-ignore` を後付けする余地あり
  - 残課題: 視覚回帰テスト未整備のまま CD 化したため、 UI 変更 PR の崩れが本番直撃しうる（下記 視覚回帰テスト 項目で対応予定）
  - 残課題: migrations 含む PR の manual approval は未設定。 SQLite ALTER TABLE 系の事故が起きたら GitHub Environments で挟む

- [x] **視覚回帰テスト** — Playwright で home の grid layout を 3 viewport (375/768/1280px) ＋ aspect-ratio で検証。 `tests/visual/` 配下に独立した npm パッケージ、 CI でも自動実行（`.github/workflows/ci.yml`）。 pixel-perfect な screenshot diff は採らず、 computed CSS (`grid-template-columns`、 `aspect-ratio`) と DOM 構造の assertion でカバー（PR #26）
  - スコープ外: empty state UI、 font / 色味の差分。 pre-seeded 構成（DB を config 評価時に migrate + seed）に統一し、 test 中に DB を mutate せん。 Playwright の `globalSetup` が `webServer` と並列で起動する仕様に依存する race を避けるため

- [ ] **空状態の視覚カバレッジ**
  - 現状 視覚回帰は seeded grid のみで、 「まだ推しが集まっとらんずら」案内のレイアウト崩れを検出できん
  - 候補: 別 Playwright project を切って `webServer` を別 port ・ 別 DB で立ち上げ、 そっち向けの empty.spec.ts を回す。 もしくは Rust 統合テストで `axum::TestServer` 経由でレスポンス HTML を assert
  - 優先度: 低。 ZINE redesign 後の本番は常時データありなので実害確率小

## 低優先度（コード品質・整備）

- [x] **800ms スリープを Config field 化** — `Config::scrape_throttle_ms` (env: `SCRAPE_THROTTLE_MS`、 既定 800) に切り出し、 `throttle_ms=0` で sleep を skip。 副次でテスト時間 2.4s → 0.06s に短縮（PR #20）

- [x] **`Regex::new(...)` の毎回コンパイル削減** — `rokinon.rs` の `OSHI_PATTERN` / `ENTRY_ID_PATTERN` を `LazyLock<Regex>` でモジュールトップに上げ、 `pitchfork.rs` と同じ形に揃えた（PR #19）

- [ ] **config テストの env 汚染による稀な flake 解消**
  - `src/server/config.rs` の `missing_database_url_errors` が、`from_env` 系テストとの並列実行で `DATABASE_URL` のプロセス env を奪い合い、高並列時に稀に失敗する（PR #36 の作業中に観測。3回再実行では再現せず、頻度は低い）
  - 原因: config テストが `std::env::set_var` / `remove_var` でプロセスグローバルな env を変更しており、並列実行でレースする
  - 対処案: `serial_test` クレート導入、または env を変更するテスト群を共有 Mutex でシリアライズ
  - 優先度: 低（既存の latent な問題。本フィーチャー起因ではない）

- [ ] **`ScrapePipeline::new()` コンストラクタ追加**
  - 場所: `src/server/scrape.rs`
  - 現状: `pub` field を直接指定する struct literal で構築。リファクタ耐性が弱い。
  - 対処: `pub fn new(source, resolver, repo, log) -> Self` を切る

- [x] **cron への `CancellationToken` 伝播** — `ScrapePipeline.cancel: CancellationToken` を持たせ、 候補ループ前で `is_cancelled()` 観測。 `main.rs` の shutdown future で ctrl_c 受信時に `cancel()` 呼ぶ。 事前 cancel した token + 候補 3 件で 1 件も処理されんことを確認（PR #13）

- [x] **SQLx offline metadata の CI チェック** — `.github/workflows/ci.yml` の `Check SQLx offline metadata` step で `cargo sqlx prepare --check` を走らせる（PR #3）

## テスト追加

- [x] **`RecommendationRepo::upsert` の `manual_override` 保護パス** — `manual_override=1` の row に upsert したとき spotify_url / spotify_image_url が保たれ、 artist/album/youtube/featured_at は更新されることを確認。 `if false && prev.manual_override` mutation で regression を捕捉できることも確認（PR #12）

- [x] **`list_recent` の 3件以上での順序テスト** — 当初 stale な TODO だった (`list_recent_albums_orders_by_latest_featured_at_desc` は既に 3 件)。 死蔵の `list_recent` 自体を削除して問題ごと閉じた（PR #18）

## 機能拡張（要相談）

- [x] **RSS から落ちた古い「推し」のバックフィル** — 案A を採用・実装。rokinon を RSS（最新10件）から entrylist ページネーション（`ROKINON_MAX_PAGES`、既定5）+ 各記事のフルページ fetch に切り替え。`scraped_entries` テーブルで記事ごとに処理済みを追跡し、パイプラインに fetch 前スキップを追加（全ソース共通）。初回は entrylist を遡って取りこぼし分を回収、2回目以降は未処理の新着のみ fetch する自己修復型。マイグレーションで既存 recommendations から bootstrap し初回 re-fetch 嵐を防止。transient 失敗（HTTP error・Spotify 解決失敗）では mark せず次回リトライを温存。抽出は `#entryBody` スコープ + og:title から artist（`『』` 除去）。発端は `entry-12966301740`（2026年5月推し）の取りこぼし（PR #36）
  - 設計: `docs/superpowers/specs/2026-05-25-rokinon-entrylist-backfill-design.md` / 計画: `docs/superpowers/plans/2026-05-25-rokinon-entrylist-backfill.md`
  - 採らなかった案: 案B（週次全件再フェッチ）/ 案C（月次アーカイブ走査）。entrylist 走査 + seen-set で恒常的に解消したため不要
  - hotfix (PR #38): 実 ameblo の entrylist は相対 href (`/stamedba/entry-….html`) を返すが `list_candidates` が href をそのまま `source_url` にしていたため `client.get(相対パス)` が builder error で全件失敗し、デプロイ以降 rokinon の取り込みが全滅していた。`make_absolute` で base_url を前置して解決。テストのフィクスチャが絶対 URL を使っていて実態と乖離していたのが見逃しの原因 → フィクスチャを相対 href に修正し、`source_url` が絶対 URL であること + list→fetch を通す end-to-end 回帰テストを追加。教訓: フィクスチャは実データのフォーマット（相対/絶対）に合わせる
  - 並び順修正 (PR #40): rokinon の `featured_at` が「YYYYMM推し」を月初 (`from_ymd_opt(y, m, 1)`) に丸めていたため、同月の記事が全て同一日付になり、`ORDER BY featured_at DESC, dedup_key ASC` の月内順序が dedup_key（spotify_url／なければ artist|album）の辞書順という時系列無関係なタイブレーカーで決まっていた。GIVĒON「BELOVED: ACT II」(実 5/16) が Francis of Delirium「Run, Run Pure Beauty」(実 5/29) より古いのに上に出る症状で発覚。JSON-LD (`@type:BlogPosting`) の `datePublished` を抽出し `date_naive()`（JST `+09:00` を保持。`naive_utc().date()` だと UTC 変換で 1 日前にずれる）で `featured_at` に使うよう変更。取得不可時は推し月初へフォールバック（`tracing::warn`）、「YYYYMM推し」判定は妥当性ゲートとして維持。本番は `scraped_entries` の rokinon 分を削除（120 件）→ `/app/scrape --source rokinon` 再走査でバックフィル（added 1 / updated 19 / skipped 80）、本番サイトで Francis (上) / GIVĒON (下) の入れ替わりを確認済み。教訓: 月単位に丸めた日付をソートキーにすると、月内の時系列がタイブレーカー（dedup_key 等）に化けて新旧と無関係になる

- [x] **他メディアソース追加（Pitchfork）** — `src/server/adapter/pitchfork.rs` で 8.0+ かつ直近 90 日を取得。同一アルバムは Rokinon と統合表示

- [x] **他メディアソース追加（funkstudy / X の taizooo）** — `src/server/adapter/funkstudy.rs` で X の taizooo の `#yetanotherfunkstudy` 付きポストを twitterapi.io 経由で取得し、ぶら下がる本人返信の Spotify アルバム URL から取り込む。アルバム URL を直接持つので `SpotifyResolver::resolve_by_album_id`（`GET /v1/albums/{id}`）で解決し、ピプラインは `spotify_url` 事前セット時のみこの ID 解決に分岐（既存ソース不変）。返信がまだ無い本体は `AppError::Retryable` で次回リトライ（検索窓で自然消滅）。`FUNKSTUDY_API_KEY` 未設定なら main はソース未登録（PR #42）
  - 設計: `docs/superpowers/specs/2026-06-01-funkstudy-source-design.md` / 計画: `docs/superpowers/plans/2026-06-01-funkstudy-source.md`
  - 実 API スモークテストで判明し修正した契約のズレ: ①replies レスポンスの top-level は docs の `replies` ではなく実際は `tweets`（alias 対応。無いと常に空のサイレント失敗）②`has_next_page` が空ページでも true を返すためページング廃止・1 ページ取得に ③QPS 制限の 429（`Retry-After` なし）に exponential backoff（3/6/12s）追加。search 直後の replies が必ず 429 になり無いと実質動かなかった。教訓: 外部 API 統合はモックだけで done にせず実接続スモークを通す
  - スモーク結果: taizooo の実投稿が Cyndi Lauper「Memphis Blues」(featured_at=2026-04-09) として DB 挿入されることを確認
  - 本番 enable 済み: `flyctl secrets set FUNKSTUDY_API_KEY=...` を設定し有効化（2026-06-02）。30 日窓を超える初回バックフィルは 1 ページ（最大 20 件）でしか拾えない（低頻度なので実害小）
  - **複数ハッシュタグ対応（PR #44）**: taizooo が最近 `#yetanotherbachstudy` を多用するため funk と両対応に。`FUNKSTUDY_HASHTAGS`（カンマ区切り・`#` 任意・既定 `yetanotherfunkstudy,yetanotherbachstudy`）で増減でき、複数なら advanced_search を `(#a OR #b)` で OR 検索。本体＋返信の Spotify 構造は同一なので抽出ロジックは不変。実 API スモーク済み（bachstudy 4 件: UA / Björk / Paul McCartney / Nuallan が end-to-end 解決）
  - follow-up: 本番は初回スクレイプ実行済み（`log.count>0`）のため、既存の直近 funk/bach は次回 cron（JST 07:00）で反映される。即時反映したい場合は `flyctl ssh console -C "/app/scrape --source funkstudy"` を手動実行（auto-mode では本番 shell write が拒否されるため要手動）
  - **表示ラベル修正（PR #46）**: `funkstudy` が `src/pages/home.rs` の `source_label` に未登録で、記事メニュー（複数ソース時のドロップダウン）に生 `source_id` のまま出ていた。`funkstudy → yetanother(funk|bach)study` を追加し、ついでに `rokinon` を `ロキノン → ロキノンには騙されないぞ`（元ネタの Ameblo タイトル）に変更。`source_label_known_ids` テストも更新。教訓: 新ソース追加時は adapter/config だけでなく `source_label` の表示マッピングも揃える（漏れると未知 id passthrough で生 ID が UI に漏れる）
  - **ハッシュタグ別ラベル ＋ #FUNKStudy 取り込み（PR #50）**: 全部 `source_id="funkstudy"` に畳んで単一ラベル `yetanother(funk|bach)study` 表示だったのを、投稿ごとに実際のハッシュタグ名で出せるようにした。`list_candidates` で検索結果 tweet の text からハッシュタグを検出（`match_configured_hashtag`: `#` アンカー + case-insensitive・設定順で先頭一致・設定側の正準表記に正規化。`#` アンカーで `#funkstudy` が `#yetanotherfunkstudy` に誤マッチしない）し、`CandidateRef.source_id_override` で `fetch_and_extract` へ運んで保存行 `source_id` に使う。**スキーマ変更なし**: scrape 追跡 `is_scraped`/`mark_scraped` はアダプタ `id()="funkstudy"` のまま・保存行 `source_id` とは元から分離している構造を利用。`#FUNKStudy` を既定検索タグに追加（adapter / config 既定 + README、`"FUNKStudy"`(行 source_id) と `"funkstudy"`(追跡 id) は case-sensitive に別物）。`source_label` を invert 方式に変更し、rokinon/pitchfork/旧 funkstudy は明示マッピング・それ以外（funkstudy 系タグ・`FUNKSTUDY_HASHTAGS` で env 追加分含む）は `#tag` フォールバック表示（env 拡張がデプロイ無しで表示にも効く）。表示箇所は従来どおり複数ソースカードのドロップダウン内のみ。制約: デプロイ前にスクレイプ済みの funkstudy 行はタグ未保存のため**バックフィル不可**、旧結合ラベルのまま残りデプロイ後の新規取得分のみ per-hashtag になる。実 API スモーク（ローカル DB）で yetanotherfunkstudy 2 / yetanotherbachstudy 3 / FUNKStudy 1（James Brown「In The Jungle Groove」）が per-hashtag で分離・取り込まれること、旧 funkstudy への fallback 0 件を確認。教訓: ①per-post の分類が要る時は行ごとに `source_id` を変えるのが最小（scrape 追跡 id と保存 source_id が分離している構造を使えばスキーマ追加不要） ②検出は「データが構造上必ず存在する地点」（検索結果 text）で行う。観測挙動依存の地点（返信レスポンスの本体ポスト有無）だと滅多に見ないドロップダウン内で無言フォールバックして気付けない
    - 設計: `docs/superpowers/specs/2026-06-09-funkstudy-hashtag-labels-design.md` / 計画: `docs/superpowers/plans/2026-06-09-funkstudy-hashtag-labels.md`
    - follow-up: 本番は初回スクレイプ済みのため過去 funk/bach 行は旧結合ラベルのまま残る。#FUNKStudy 含む新規は次回 cron（JST 07:00）で反映。即時反映は `flyctl ssh console -C "/app/scrape --source funkstudy"` を手動実行（auto-mode では本番 shell write 拒否のため要手動）
  - **クレジット切れ障害 ＋ 増分取得化（PR #52）**: twitterapi.io のクレジットが切れ、2026-06 中旬〜07-16 の定期 run が `402 Payment Required` で全滅していた（発覚は「日時取得ちゃんと動いてる?」のヘルスチェック質問から。fly logs の ERROR で判明）。$10 チャージで即復旧、`FUNKSTUDY_BACKFILL_DAYS=45` の手動リペア実行で**取り逃しゼロ**を確認（障害期間に対象タグの投稿自体が無かった）。再発時のコスト圧縮として advanced_search を増分化: `ScrapeLog::last_success_at`（scrape_runs の直近 success）をアンカーに `since = max(前回成功 − 7日, 今日 − FUNKSTUDY_BACKFILL_DAYS)`。通常運転の窓 30日 → 8日、Spotify 返信が付かず Retryable で残る候補の毎日 replies 再取得も 8日で打ち切り。失敗 run はアンカーを進めないので障害後は自動で窓が広がる自己回復型。`bin/scrape` は意図的にアンカー非配線（env の日数がそのまま効くリペア用の逃げ道、deploy.md に手順追記）。教訓: ①外部 API の従量課金は残高切れが「静かな全滅」になる。ERROR ログは cron 任せにせず、たまに fly logs か /readyz 相当の監視で見る ②twitterapi.io は Stripe 決済・プリペイドなので少額チャージ運用が正解（サービス消滅リスクに大金を預けない）
  - **公式 X API へ移行（PR #54）**: twitterapi.io が 2026-12-19 に永久終了し、定期 run が `410 Gone` で全滅（最後の成功は 2026-12-17 22:00 UTC）。公式 `GET /2/tweets/search/all` に置き換え、キーは `FUNKSTUDY_API_KEY` → `X_BEARER_TOKEN`。課金は返ってきたポスト 1 件 $0.005
    - 2026-12-25 に本番で実接続を確認し、停止中の 6 件（12/21〜12/24 分）を回収済み。旧 `FUNKSTUDY_API_KEY` は unset 済み
    - 教訓: `search/all` は空や短いページでも `next_token` が付きうるので、終端は件数でなく `next_token` の有無で判定する

- [ ] **should_warn_zero_items の誤警報修正**
  - 「0 items from N candidates — suspect source structure change」ERROR が、新規なしの定常状態（全候補が `is_scraped` で dedupe skip）でも毎回発火する。rokinon / pitchfork で毎日、funkstudy 手動リペアでも観測
  - 対処: dedupe skip を errored 同様にカウントして警告条件から除外（`candidates - errored - deduped > 5`）。毎回鳴る ERROR は本物の構造変化を埋もれさせる

- [ ] **他メディアソース追加**
  - `MediaSource` trait は trait object 化されとるけぇ、新メディア追加は impl 1つ + `main.rs` の選択分岐 1行。
  - 候補例: 他の音楽批評ブログ、Bandcamp Daily、Pitchfork BNM の RSS、etc.

- [ ] **メディア／月で絞れる UI フィルタ**
  - 現状: 100件の単一グリッドのみ
  - 場所: `src/pages/home.rs`、route 追加が必要
  - 対処: `?source=rokinon&month=2026-05` クエリパラメータ + サーバ関数で WHERE 追加

- [ ] **manual_override 切替 UI**
  - DB スキーマには field あるが、操作 UI なし。要 admin auth。
  - もしくはこの field を削除して将来必要になったら入れ直す（review でも指摘済み）

- [ ] **RSS / JSON フィード提供**
  - 集約サイトとしては自前の RSS / JSON を出すと再利用しやすい
  - 場所: `src/main.rs` に `axum::routing::get("/feed.xml", ...)` 追加

## 確実な不要候補（必要なら削除して整理）

- `manual_override` カラム — 使う UI がないなら一旦消すのも選択肢（YAGNI）
