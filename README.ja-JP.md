<div align="center">

<img src="docs/brand/rushwind-icon.svg" width="120" alt="RushWind Admin" />

# RushWind Admin｜疾風

**エンタープライズ向けのオールインワン管理画面スキャフォールド：Rust バックエンド + 三択フロントエンド（Vue3 Vben / Vue3 Element Plus / React19 Antd）**

[![License](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.81+-DEA584?logo=rust)](https://www.rust-lang.org/)
[![Vue](https://img.shields.io/badge/Vue-3.x-4FC08D?logo=vuedotjs)](https://vuejs.org/)
[![React](https://img.shields.io/badge/React-19.x-61DAFB?logo=react)](https://react.dev/)
[![Docker](https://img.shields.io/badge/Docker-Ready-2496ED?logo=docker)](https://www.docker.com/)
[![last commit](https://img.shields.io/github/last-commit/tx7do/rushwind-admin?label=last%20commit&color=8A8A2E)](https://github.com/tx7do/rushwind-admin/commits)
[![codecov](https://codecov.io/gh/tx7do/rushwind-admin/graph/badge.svg)](https://codecov.io/gh/tx7do/rushwind-admin)
[![PRs Welcome](https://img.shields.io/badge/PRs-Welcome-2EA043)](https://github.com/tx7do/rushwind-admin/pulls)

[English](./README.md) | [中文](./README.zh-CN.md) | **日本語**

</div>

---

## 30 秒でわかるコアアーキテクチャ

<div align="center">
  <img src="./docs/diagrams/core-architecture.ja-JP.svg" width="960" alt="コアアーキテクチャ図：Protobuf 契約からルートテーブル・サービス trait・エラーステータステーブル・TypeScript クライアントをビルド時に生成。Rust 単一バイナリが REST・SSE・タスク worker・cron を担う。リクエストはバインディング層 → 認証ゲート → 生成 handler → Service → Repo を通る。データ層はプラットフォーム / テナント / システムの 3 つのビューからクエリ述語を派生させてマルチテナント分離を行い、PostgreSQL・Redis・MinIO の上に載る。フロントエンドは React / Vue Element Plus / Vue Vben の三択" />
</div>

押さえておくのは 4 つ：**契約**が唯一の事実源、**バックエンド**は Rust の 1 バイナリ、**分離**はデータ層で行う、**フロントエンド**は三択。層ごとの解説は[アーキテクチャ](#アーキテクチャ)と[チュートリアル第 1 章：アーキテクチャ概観](./docs/tutorial/01-architecture-overview.md)を参照。

---

## プロジェクトのハイライト

- **3 種類のフロントエンド、三択であり三合一ではない**：`Vue3 Vben`（Ant Design Vue）、`Vue3 Element Plus`、`React19 Antd` は**同一バックエンドに対する 3 つの並列実装**であり、スタックの異なるチームがそれぞれに合うものを選べる —— **各チームが 1 つ、各デプロイが 1 つ**。各エディションは独立したパッケージルートとデプロイスクリプトを持ち、他に依存しない。1 つに決めたら残り 2 つのディレクトリは削除してよい
- **エンタープライズ RBAC**：マルチテナント、マルチロール、マルチ部署、メニュー / ボタン / データレベルの権限制御（ポリシーは DB 保存で `ResetPolicies` によりホットリロード、ポリシーエンジンの形式は組み込みエバリュエータ / OPA `rbac.rego` を切り替え可能）
- **契約駆動・エンドツーエンドのコード生成**：Protobuf が唯一の API 契約 —— ルートテーブル、エラーステータステーブル、サービス trait、マウントグルーはビルド時に決定論的に生成され、リポジトリに手書きルートは 1 本もない。TypeScript クライアントも同じ契約から生成される。契約を 1 か所変えればバックエンドと 3 クライアントが同時に追従する
- **セキュリティと等級保護コンプライアンス（等保 2.0）**：6 種の監査ログ、パスワードポリシー三種セット、TOTP MFA、パスワードのアプリケーション層暗号化、動的 RBAC とマルチテナント分離 —— [セキュリティと等級保護コンプライアンス](#セキュリティと等級保護コンプライアンス等保-20)を参照
- **本番 ready**：JWT RS256 認証、統一 4 フィールドエラーエンベロープ、CORS、SSE プッシュ、非同期タスクキュー、Swagger / ReDoc ドキュメントサービス、Docker デプロイスクリプト
- **すぐ使える可観測性**：プラグイン式マルチシンクログ（stdout / file / database / fluent / HTTP / archive）、リクエスト ID 相関、プロセスレベルのパニック報告
- **承認フローエンジン**：トークン状態機械・グラフ走査・ゲートウェイ / サブプロセス意味論を備えた独立エンジンコア（[rushwind-flow](https://github.com/tx7do/rushwind)、第三者依存ゼロ）。デザイナ定義、公開検証、転送 / 追加承認、委任、タイムアウトエスカレーションまで全チェーン実装 —— [承認フロー](#承認フロー)を参照

### なぜ 3 種類のフロントエンドなのか

**チームによってスタックが違うからであり、1 チームが React と Vue の両方を必要とするからではない。** バックエンドは 1 つ、API 契約は 1 つ、フロントエンド実装は 3 つ —— 好みのものを 1 つ取ればよい。3 つすべてを使える状態に保つのは**上流**のコストであり、あなたが保守するのは選んだ 1 つだけで、残り 2 つのディレクトリは削除してよい。

---

## ここから始める

- **体系的に学ぶ場合**：[ドキュメント索引](./docs/README.md)から。ドキュメントは**チュートリアル層**（[全 10 章の段階的チュートリアル](./docs/tutorial/README.md)：空の環境から独立した業務モジュール、監査コンプライアンス、セキュアな本番導入まで）と**リファレンス層**（サブシステムごとに唯一の権威仕様）に分かれており、索引には役割別（フルスタック導入 / バックエンド / フロントエンド / 運用とセキュリティ）の推奨読書経路が示されている
- **先に動くものを見たい場合**：下記の[デモ](#デモ)を開き、続いて[クイックスタート](#クイックスタート)へ

---

## コードリポジトリ

| プラットフォーム | URL |
|------|------|
| GitHub | <https://github.com/tx7do/rushwind-admin> |

---

## デモ

3 つの URL は 1 つのバックエンド能力の並列デモ —— **並べて開いてみてほしい。あなたが欲しいのはそのうち 1 つだけだ**：

| フロントエンド | デモ |
|---------|--------|
| Vue3 Vben | <https://vben.admin.gowind.cloud> |
| Vue3 Element Plus | <https://ele.admin.gowind.cloud> |
| React | <https://react.admin.gowind.cloud> |

- バックエンド Swagger：<https://api.demo.admin.gowind.cloud/docs/>
- デフォルトアカウント：`admin` / `Abcd@1234`

---

## クイックスタート

### 環境要件

| ツール | バージョン |
|------|------|
| Rust | stable（ワークスペース `rust-version = 1.81`）、rustfmt / clippy コンポーネント同梱 |
| buf | 最新版。**PATH 必須**（注釈ディスクリプタのコンパイルに `buf build` を使用）：`curl -fsSL https://buf.build/install.sh \| sh`、または [GitHub releases](https://github.com/bufbuild/buf/releases) の単一バイナリ |
| bash | 同期 / 台架スクリプトの実行（Windows は Git Bash 推奨） |
| Docker | 20.0+（ローカルミドルウェア） |
| Node.js | `^20.19.0 \|\| >=22.12.0` —— 3 つの `engines` の交集は vue-element が決めている（vue-vben は `>=20.11.0` しか要求しない）。**21.x は満たさない**、20.18 以下も不可 |
| pnpm | `>= 10.0.0`（vue-vben はさらに `packageManager` で `pnpm@11.18.0` を固定。corepack を有効（`corepack enable`）にすれば自動で切り替わる） |

### 依存関係の解決

フレームワークおよびユーティリティの依存（RushWind フレームワーク、rust-utils）はリビジョン固定の Git 依存であり、本リポジトリのクローンだけでビルドできる。兄弟リポジトリは不要。フレームワークをローカルで改修する場合のみ、`rushwind/` を兄弟ディレクトリにクローンし、ワークスペースの `[patch]` セクションを一時的にローカルパスへ向ける（フレームワーク貢献者向けワークフロー）。

> ⚠️ **Windows 必読**：JWT チェーンが推移的に `aws-lc-sys` を引き込み、Windows MSVC では NASM でアセンブルする。NASM が無いとビルドスクリプト内で失敗する。すべての cargo コマンドに `AWS_LC_SYS_PREBUILT_NASM=1` を前置する（またはユーザー環境変数に設定）：Git Bash なら `export AWS_LC_SYS_PREBUILT_NASM=1`、PowerShell なら `$env:AWS_LC_SYS_PREBUILT_NASM = "1"`。またミドルウェアのアドレスは常に `127.0.0.1` と書き、`localhost` は使わない（先に `::1` へ解決され、原因不明のプールタイムアウトになる）。

### ローカルミドルウェアの起動

起動時に PostgreSQL と Redis へ接続し、どちらかが無ければ終了する。MinIO はソフト依存 —— oss 設定が無ければオブジェクトストレージ面を無効化して起動自体は継続する（ファイルサービスはローカルディスクのミラーにフォールバック）：

```shell
docker run -d --name rw-pg    -p 5432:5432 -e POSTGRES_PASSWORD='*Abcd123456' -e POSTGRES_DB=rushwind_admin postgres:16
docker run -d --name rw-redis -p 6379:6379 redis:7 redis-server --requirepass '*Abcd123456'
docker run -d --name rw-minio -p 9000:9000 -e MINIO_ROOT_USER=root -e MINIO_ROOT_PASSWORD='*Abcd123456' minio/minio server /data
```

認証情報はリポジトリ内 yaml の既定値とそのまま一致させてあるので、下の上書きはアドレスという新しい情報だけを持つ。Redis の `--requirepass` は省略不可：設定がパスワード付きのため、パスワード無しの Redis は WRONGPASS / NOAUTH を返す。

> リポジトリには `backend/testbed/docker-compose.yml` もあるが、**あれは差分台架のスタックで開発用ではない**：pg / redis / minio に加えて Go リファレンスバックエンドを起動し、3 つの基盤サービスはホストポートを公開しないため、ローカルバックエンドをそこへ向けても接続タイムアウトになるだけだ。

### バックエンド起動

> 設定は `backend/apps/admin/configs/`（`server.yaml` / `auth.yaml` / `data.yaml` / `oss.yaml` / `logger.yaml`、**実行時にディスクから読み込み、変更は再起動で反映**）。yaml のミドルウェアアドレスはコンテナのホスト名なので、ホスト側で動かす場合は環境変数でアドレスを上書きする（認証情報はそのまま）：

```shell
cd backend

export AWS_LC_SYS_PREBUILT_NASM=1   # Windows のみ
export RUSHWIND_DATABASE_SOURCE="postgres://postgres:*Abcd123456@127.0.0.1:5432/rushwind_admin?sslmode=disable"
export RUSHWIND_REDIS_ADDR="127.0.0.1:6379"
export RUSHWIND_REDIS_PASSWORD="*Abcd123456"
export RUSHWIND_OSS_ENDPOINT="127.0.0.1:9000"

cargo run -p admin   # バイナリ admin、REST :7788 + SSE :7789 で待受（業務モジュール面も同一プロセス）
```

- `RUSHWIND_DATABASE_SOURCE` は URL 形式が必須（sqlx は libpq の key=value 形式を受け付けない）。ローカル開発 DB には `?sslmode=disable` を付ける
- 設定ディレクトリは `RUSHWIND_CONFIG_DIR` で固定できる（設定するとそれが唯一のソースになり、`data.yaml` の無いディレクトリでは起動に失敗する）
- `configs/jwt_public_key.pem` と `auth.yaml` 内の鍵は**デモ用鍵** —— 本番導入時は必ず交換する
- 初回ビルドは数分かかる。**起動から待受までは 24〜50 秒が正常** —— 起動シーケンスにマイグレーションとシード（いずれも冪等）が含まれ、その後 REST（:7788）、SSE（:7789、`/events`）、タスクワーカー、cron が起動する
- 環境変数の全一覧、起動シーケンスの段階解説、よくあるエラー表は[チュートリアル第 2 章](./docs/tutorial/02-get-it-running.md)にある

### バックエンドの検証

```shell
# トークン無しでゲート付きルートへ → 統一 4 フィールドエラーエンベロープ（code/reason/message/metadata）
curl -s http://127.0.0.1:7788/admin/v1/users
#   {"code":401,"reason":"UNAUTHORIZED","message":"missing bearer token",...}

# OpenAPI 仕様（契約ビルドの産物を埋め込み。ドキュメント端点は認証不要）
curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:7788/q/openapi.yaml

# トークン無しの SSE プローブ → 401：サービスは起動しておりゲートも効いている（これが期待値）
curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:7789/events
```

ブラウザで <http://127.0.0.1:7788/q/swagger-ui> または `/q/redoc` を開く —— `server.yaml` の `enable_swagger` / `enable_redoc` スイッチで制御する。

### 契約同期

proto 契約はスクリプトで上流の契約ソースから同期し、MANIFEST チェックサムゲートで守られる：

```shell
bash backend/apps/admin/api/sync-protos.sh          # proto を同期し MANIFEST を再構築
bash backend/apps/admin/api/sync-protos.sh --check  # 検証ゲート（CI と同一）
```

同期元の既定パスと上書き方法はスクリプト先頭の説明を参照。`backend/apps/admin/api/protos/` は**手で編集しない**。

### 品質ゲート

```shell
cd backend
cargo fmt -p auth -p admin -p admin-diff -p biz-proto-build -- --check
cargo clippy --workspace -- -D warnings
cargo test --workspace
bash apps/admin/api/sync-protos.sh --check          # 契約同期ゲート
```

4 ゲートは CI（ubuntu + windows マトリクス）と一致する。CI はさらに 3 つのフロントエンドスナップショットゲート（`bash frontend/admin/sync-frontend.sh <react|vue-element|vue-vben> --check`）と fork 成果物ゲート（`bash backend/apps/admin/api/gen-artifacts.sh --check`）を実行する。push 前にローカルで緑であることが貢献の前提条件。

### フロントエンド起動

フロントエンドは `frontend/admin` 配下。**下の表もコマンドも三択**：チームに合うエディションを 1 つ動かす（3 つとも `pnpm install` で導入する）：

| フロントエンド | ディレクトリ | コマンド | ポート |
|---------|------|---------|------|
| React | `frontend/admin/react` | `pnpm dev` | 15888 |
| Vue Element | `frontend/admin/vue-element` | `pnpm dev` | 15777 |
| Vue Vben | `frontend/admin/vue-vben` | `pnpm dev` | 15666 |

```shell
# 1 つ選び、そのエディションへ cd してから導入・起動する。
# リポジトリルートにも frontend/admin/ にも package.json は無いので、
# そこで pnpm install しても ENOENT になるだけ。
cd frontend/admin/react
pnpm install
pnpm dev                    # ポート 15888

# 他の 2 エディション：
cd frontend/admin/vue-element && pnpm install && pnpm dev            # ポート 15777
cd frontend/admin/vue-vben   && pnpm install && pnpm dev             # ポート 15666
```

ブラウザでそのポートを開き、シード済みの管理者 **`admin` / `Abcd@1234`** でログインする（テナント番号は空欄でプラットフォームログイン）。3 つの dev プロキシはいずれも書き換え無しで `127.0.0.1:7788` を向いており（バックエンドのルートは自ら `/admin/v1` 接頭辞を持つ）、SSE はプロキシを通さず `:7789/events` へ直結する。

---

## 技術スタック

<table>
<tr><th>レイヤー</th><th>技術</th></tr>
<tr><td><strong>バックエンドフレームワーク</strong></td><td><code>Rust</code>（edition 2021 / MSRV 1.81） · <code>RushWind</code> フレームワーク · <code>axum 0.8</code> · <code>tokio</code></td></tr>
<tr><td><strong>契約パイプライン</strong></td><td><code>Protobuf</code> · <code>buf + protox</code> · <code>prost / prost-reflect / pbjson</code> · <code>rushwind-gen-http</code>（ルート生成）</td></tr>
<tr><td><strong>ストレージ</strong></td><td><code>SeaORM</code> · <code>PostgreSQL</code> · <code>Redis</code>（セッション / 認証コード / pub-sub） · <code>MinIO</code>（S3 互換オブジェクトストレージ）</td></tr>
<tr><td><strong>認証・認可</strong></td><td><code>JWT RS256</code>（rushwind-authn-jwt） · <code>動的 RBAC</code>（ポリシーは DB 保存、<code>ResetPolicies</code> ホットリロード、組み込みエバリュエータ / OPA）</td></tr>
<tr><td><strong>リアルタイム</strong></td><td><code>SSE</code>（サーバープッシュ） · Postgres 非同期タスクキュー（worker + cron プロデューサー）</td></tr>
<tr><td><strong>可観測性</strong></td><td>プラグイン式マルチシンクログ（stdout / file / database / fluent / HTTP / archive） · <code>RUST_LOG</code> フィルタ · リクエスト ID 相関</td></tr>
<tr><td><strong>フロントエンド</strong></td><td><strong>三択</strong> —— 下 3 行は並列の選択肢であり、1 つを取る（全部ではない）</td></tr>
<tr><td><strong>Vue Vben 版</strong></td><td><code>Vue 3</code> · <code>TypeScript</code> · <code>Vite</code> · <code>Ant Design Vue</code> · <code>Vben Admin</code></td></tr>
<tr><td><strong>Vue Element 版</strong></td><td><code>Vue 3</code> · <code>TypeScript</code> · <code>Vite</code> · <code>Element Plus</code>（軽量版）</td></tr>
<tr><td><strong>React 版</strong></td><td><code>React 19</code> · <code>TypeScript</code> · <code>Vite</code> · <code>Zustand</code> · <code>Ant Design V6</code>（UMI 不使用）</td></tr>
<tr><td><strong>デプロイと運用</strong></td><td><code>Docker</code> · <code>Nginx</code>（CSP / X-Frame-Options / HSTS） · <code>Swagger UI / ReDoc</code></td></tr>
<tr><td><strong>品質ゲート</strong></td><td><code>cargo fmt / clippy / test</code> · 契約同期ゲート · フロントエンドスナップショットゲート · <code>GitHub Actions</code>（ubuntu + windows マトリクス）</td></tr>
</table>

---

## セキュリティと等級保護コンプライアンス（等保 2.0）

本プロジェクトのセキュリティ機能は『ネットワーク安全等級保護 2.0』（レベル 2/3）の技術要件に基づいて設計されており、プライバシー性の高いエンタープライズ私的導入シーンでそのまま使える：

| 等保技術要件 | 実装 |
|------------|---------|
| **安全監査** | 6 種の監査ログ（ログイン / 操作 / API / データアクセス / 権限変更 / ポリシー評価）をフルカバーし、クライアント IP とリクエスト ID（`x-request-id`、三段フォールバック）を記録。保持方針：監査行は append-only（テナント削除時の掃除を除く）で、アーカイブジョブの面は配線済み（毎日 03:30 の `audit_log_archive`）—— **期限超過のエクスポートとパージはまだプレースホルダ**なので、監査テーブルの容量は無制限前提で計画すること |
| **身份認証** | パスワード複雑度（8 文字以上・4 種中 3 種）、過去パスワード再利用チェック（既定近接 3 件）、パスワード有効期限（既定 90 日）—— しきい値は「パラメータ管理」コンソールで調整可能；TOTP 多要素認証；段階的画像認証コード；ログイン失敗レート制限（IP + ユーザー名）；設定可能なログイン制限ポリシー |
| **アクセス制御** | 動的 RBAC エンジン。ロール—権限—API マッピングは DB に保存し、`ResetPolicies` でホットリロード；メニュー / ボタンレベルの権限制御；ロール単位の行レベルデータ範囲とフィールドレベル権限（ブラックリスト項目はレスポンスから自動トリミング）；認可判定ごとにポリシー評価ログを記録 |
| **マルチテナント分離** | ストレージ層でのデータ分離：読み取りにテナントフィルタを自動注入、書き込みはテナント偽装を防止、更新 / 削除はテナント述語を強制（越境変更は 0 行に当たる）；テナントリクエストは `(path, method)` で Api テーブルにより fail-closed 検証；プランのモジュールホワイトリストと期限切れ読み取り専用ポリシー |
| **データ機密性** | パスワードの伝送時アプリケーション層 RSA エンベロープ暗号化、保存時 bcrypt ハッシュ；JWT RS256 非対称署名；refresh token は HttpOnly Cookie（パスはリフレッシュ端点に固定、`Secure` は TLS に追随）；トランスポート層 TLS はデプロイ層（バックエンド設定または nginx）で終端 |
| **バックアップ・リカバリ** | `backup` タスク種別は cron でスケジュールできるが、worker 側の実行器はまだプレースホルダ（ログのみ、pg_dump は未実行）。まずは DB 側のツールで実際のバックアップを確保すること |
| **フロントエンドセキュリティ** | 各エディションが `scripts/deploy/nginx.conf` を同梱し、本番で X-Frame-Options / HSTS / Content-Security-Policy ヘッダーを送出；react 版はさらにビルド時に `index.html` へ CSP `<meta>` を注入するため、Web サーバーを差し替えても防御が残る |

> **注記**：等保評価には技術要件以外に管理制度・物理環境・人員組織などの非ソフトウェア範疇も含まれる。本プロジェクトがカバーするのは技術措置の部分であり、私的導入の等保評価準備を直接支援できるが、完全な等保評価プロセスの代替にはならない。

---

## 機能一覧

> 各一覧ページ（業務データと監査ログ）は現在の絞り込み条件でページング集約エクスポートに対応、CSV / XLSX 形式（上限 1 万行）。バックエンドのモジュール別実装状況は[現在の進捗](#現在の進捗)を参照。

### 組織と権限

| 機能 | 説明 |
|------|-----|
| ユーザー管理 | ユーザーの管理・照会、高度な検索と部署連動のユーザー一覧に対応。有効/無効化、上司の設定/解除、パスワードリセット、マルチロール・マルチ部署・上司の設定、ワンクリックユーザーログインなど |
| テナント管理 | テナントの管理。新規作成時にテナント部署・既定ロール・管理者を自動初期化。プラン設定、有効/無効化、テナント管理者へのワンクリックログイン、テナントのごみ箱（削除はごみ箱へ入り、表示 / 復元 / パージはプラットフォームゲートで制御、パージはドメイン全体へ連鎖）に対応 |
| プランとクォータ管理 | テナントのサブスクリプションプランとリソースクォータ（モジュールホワイトリスト、使用量上限）の管理、プランとクォータ項目の CRUD に対応 |
| ロール管理 | ロールとロールグループの管理、ロール連動のユーザー一覧、メニュー認可、行レベルデータ範囲（5 段階 / カスタム組織ユニット集合）とフィールドレベル権限（ブラックリスト項目集合）、一括メンバー追加・削除；親子ロールの権限継承（子の集合は親の付与範囲内に保ち、双方向に再整合、親チェーン上の循環を検査） |
| 権限管理 | 権限グループ・メニュー・権限ポイントの管理、ツリー表示に対応 |
| 組織管理 | 組織の管理、ツリー表示に対応 |
| 役職管理 | ユーザー役職の管理、役職はユーザーのタグとして機能；Excel インポートに対応（クライアントテンプレートダウンロード、既存 API による行単位作成、行レベルエラーレポート、所属組織列は組織名で完全一致照合） |
| メニュー管理 | システムメニュー・操作権限・ボタン権限識別子の設定（ディレクトリ・メニュー・ボタン）；メニュー同期に対応（3 フロントエンド対応、トランザクション再構築 or 増分マージの 2 モード、マージモードはフルパス一致で原位置更新し既存メニュー ID とロール認可を保持） |

### システム機能

| 機能 | 説明 |
|------|-----|
| API 管理 | API の管理と同期機能、主に権限ポイント新規作成時のエンドポイント選択に使用。ツリー表示、操作ログのリクエスト/レスポンス記録設定に対応 |
| 辞書管理 | データ辞書の大カテゴリと小カテゴリの管理、大カテゴリ→小カテゴリの連動、サーバーサイド複数列ソート、インポート・エクスポートに対応 |
| タスクスケジューリング | タスクと実行ログの管理・照会、新規・変更・削除・起動・一時停止・即時実行に対応 |
| ファイル管理 | ファイルアップロードの管理、照会・OSS/ローカルへのアップロード・ダウンロード・URL コピー・削除・画像プレビューに対応 |
| ログインポリシー | ログイン制限ポリシーの管理、対象ユーザーの制限タイプ・方式・値・理由を設定 |
| アカウントログイン | ユーザー名 / メール / 電話番号のマルチ識別子ログイン、画像認証コード・ログインポリシー・TOTP MFA と組み合わせ可能；OIDC シングルサインオン（`SSO_OIDC_*` 環境変数で有効化、discovery キャッシュ + state の単回消費によるリプレイ防止 + メールによるローカルアカウントマッピング、自動プロビジョニング可）とテナントホワイトラベル照会（ログイン前にテナント番号で名称 / ロゴを取得、未命中と未設定は同一回答で列挙防止） |
| 多要素認証（MFA） | TOTP ベースの多要素認証、ログインチャレンジ、個人センターでのバインド管理、管理者による MFA リセットの救済パスを含む |
| パスワード復旧 | メール認証コードによるパスワード復旧：コードは 10 分間・1 回限り有効、成功時に全セッション失効、ユーザー列挙防止のためサイレント処理 |
| 通知チャネル | 通知チャネル（EMAIL / WEBHOOK / SMS と 39 の EXT 拡張チャネル）の管理。拡張チャネル設定は schema に応じて動的レンダリング（機密フィールドは暗号化保存・一覧はマスキング表示・空欄は保持）、テスト送信前にタイプ別の設定存在プレチェックを実施 |
| 通知テンプレート | プラットフォーム全体の `{{var}}` プレースホルダテンプレート管理、コードはグローバル一意、変数セットによる試しレンダリングに対応（未認識プレースホルダは名前単位でエラー） |
| 通知設定 | ユーザー自身のサイレント時間帯（0 時をまたぐ窓に対応）と社内メッセージのカテゴリ別配信停止、読み書きは現在の操作者にアンカー |
| オンラインユーザー | 現在のオンラインセッション（ユーザー・テナント・クライアント種別・ログイン IP・User-Agent・デバイス ID・ログイン時刻）の表示、キーワード絞り込み・ページング・セッション単位の強制ログアウトに対応 |
| サービス監視 | サービス実行時メトリクス（CPU コア数、メモリ、スレッド、稼働時間など）の読み取り専用表示、自動リフレッシュ |
| スクリプトシステム | スクリプトレベルのプラグインシステム（Lua / JavaScript、DB を事実のソース、管理画面の変更は即時反映）：エンティティライフサイクルフック（before は否決可能 / after は非同期）、定時タスク、HTTP 外部送信（ドメインホワイトリスト fail-closed）、ドライランと実行ログ |
| パラメータ管理 | プラットフォーム全体のシステムパラメータのキーバリュー管理（業務辞書とは別物）、内蔵パラメータは起動時にシード・削除禁止；サービス側はキャッシュ accessor 経由で読み取り、マルチインスタンス構成では Redis pub/sub で変更をブロードキャストし各インスタンスのキャッシュを無効化 |
| マシン認証情報（AK/SK） | テナント単位の AccessKey / SecretKey 管理：作成時に Secret を 1 回だけ表示、有効/無効化・削除・ローテーションリセットに対応（ローテーション後の旧 Secret は即時無効）；AK/Secret はレート制限付き（IP + AK 単位）の交換エンドポイントでテナントスコープのマシン JWT（machine ロール、access トークンのみ）と交換可能 |
| BI ダッシュボード | デザイナーが生成したダッシュボード / ビッグスクリーン / テンプレートの管理：デザイナー schema を原文のまま透過、コードはテナント内一意、更新は楽観ロックのバージョン検証付き、内蔵テンプレートは削除禁止・ワンクリック複製でテナント資産化、起動時にベースラインテンプレートをシード |
| 印刷テンプレート | 印刷テンプレート管理 + サーバーサイド PDF レンダリング：フロントエンドカーネルが最終ドキュメント HTML を生成し、バックエンドはローカルの Chrome/Edge（CHROME_PATH 探索 / Edge フォールバック）でゼロマージン印刷。「プレビューの通りに印刷」され、バックエンドはテンプレートの再レイアウトも解析もしない |
| 監視アラート | メトリクスしきい値アラートルール（スレッド / メモリ / DB 接続数 / DB 接続性 / Redis 容量）、手動即時評価に対応；アラート→リカバリのペア通知、越限継続中はクールダウンで再送制御、収集失敗回では firing 状態をクリアしない（ジッターをリカバリと誤判定しない） |
| システムタスク巡検 | システムレベル常駐タスクの読み取り専用巡検：スケジューラエントリ（cron / 前回 / 次回エンキュー）+ タスクタイプ別のキュー状態と最近の失敗明細、worker が一度も起動していない場合はエラーではなく空面で回答 |
| AI アシスタント | LLM プロバイダ管理（OpenAI 互換 / ローカルモデル、API Key 暗号化保存 + マスキング表示）、会話とメッセージ、ナレッジベース（ドキュメントのチャンク分割・ベクトル化登録、pgvector コサイン検索）、Agent アプリ（5 ノードのグラフオーケストレーションエンジン：start / knowledge / llm / condition / end、テンプレートと条件式、実行トレースと token 使用量を記録）、コンテンツ生成（4 シナリオ）、使用量台帳と月次サマリー；NL2SQL スマートクエリは明示的に NOT_IMPLEMENTED（4 層の読み取り専用ガードチェーンが未完のため生成 SQL は実行しない） |
| 言語管理 | システム対応言語の管理、言語名・言語コード・ローカル名・有効状態と既定状態を設定 |

### 承認フロー

| 機能 | 説明 |
|------|-----|
| プロセス定義 | デザイナのキャンバス JSON をテナント単位で保存、コード + バージョンで一意。バージョンはサーバが採番し、作成は強制的に下書き。内容編集は下書き限定、公開前にエンジンの全量バリデータを実行（エラーはノード ID 付きでキャンバスが特定可能）。ENABLED 定義は不変で、変更は新バージョンを作成 |
| 申請提出 | コード + バージョンで ENABLED 定義を取得して起動、フォームデータはインスタンス変数に変換（ゲートウェイ条件と動的承認者が名前空間を共有）。起動前に月次プラン配额ゲート（`WORKFLOW_INSTANCE`、配额項目が無ければ fail-open）、超過時は即時通知 |
| 承認処理 | 承認 / 却下でインスタンスを終結または前進。転送と追加承認者は在职ユーザーを要求し、監査と通知を同時に記録。自己承認は 64 段の連鎖深度上限付きで自動通過 |
| 撤回 | 申請者本人のみが進行中の申請を撤回可能。保留中の全タスクとトークンを連鎖取消し、取消前に元の担当者一覧を取得して通知する |
| 自分の保留 / 完了 / 起案 | 三態リスト。完了は承認ログ、起案はインスタンス作成者から取得。詳細は承認履歴と申請フォームを含み、インスタンス単位の参照は起案者と過去の承認者に限定 |
| 承認委任 | 一人一件、受任者は在职かつ本人以外、自分の委任のみ設定可能 |
| 休暇申請 | サンプル業務：事由必須、期間の逆転を拒否、366 日上限、暦日で日数計算。終結はチケット↔インスタンスの関連を再検証するコールバックで書き戻し（PENDING のみ、冪等）、自己承認の窓は提出後の突合で補完、APPROVED チケットは削除不可 |
| タイムアウト巡回 | 毎時滞留タスクを走査し 24h で催促、72h でエスカレーション、`reminded_at` / `escalated_at` で重複防止 |

### メッセージとログ

| 機能 | 説明 |
|------|-----|
| メッセージ分類 | メッセージ分類の管理、2 レベルのカスタム分類に対応、メッセージ管理の分類選択に使用 |
| メッセージ管理 | メッセージの管理、送信範囲（全ユーザー / 指定ユーザー）別送信と取り消しに対応、全ユーザーブロードキャストは非同期タスクキューで配信（レジューム可能・冪等）、既読状態と既読時刻を確認可能 |
| 社内メッセージ | 社内メッセージの管理、詳細表示・削除・既読化・すべて既読に対応 |
| ログインログ | ログインログの一覧照会、成功・失敗を記録、IP 所在地記録に対応 |
| 操作ログ | 操作ログの一覧照会、正常・異常な操作を記録、IP 所在地記録とリソース特定、詳細表示に対応 |
| API ログ | API ログの一覧照会、操作者・リクエストパス・メソッド・成功状態を記録、IP 所在地記録に対応 |
| データログ | データアクセスログの一覧照会、SQL の語彙マスキング、関連テーブル名とデータ分類の自動抽出（**読み取り面は用意済み、収集面は未配線**のため一覧は現状空） |
| 権限ログ | 権限変更ログの一覧照会、操作者・対象オブジェクト・理由を記録、リクエストスナップショットを保持 |
| ポリシー評価ログ | ポリシー評価ログの一覧照会、認可判定の結果と評価コンテキストを記録、trace_id による関連調査に対応 |
| Redis キャッシュ監視 | Redis キャッシュ監視、Redis INFO・DBSIZE・スローログの読み取り専用表示、書き込み操作なし |

### 個人センター

| 機能 | 説明 |
|------|-----|
| 個人センター | 個人情報の表示・変更、最終ログイン情報の確認、パスワード変更、メールバインド・再バインド（認証コード検証）など |
| 自分のセッション | 自分自身のオンラインセッション（ログイン IP・デバイス・ログイン時刻）の表示、現在のセッションは表示のみ、他は個別にログアウト可能 |

---

## プロジェクト構成

```text
rushwind-admin/
├── backend/
│   ├── crates/
│   │   ├── auth/                   # 認証ゲート（フレームワーク crate。ステータスはリテラル固定、等価ガードは app 側）
│   │   └── biz-proto-build/        # 契約ビルドエンジン（manifest_dir/api レイアウト、1 プール多フェース）
│   ├── testbed/
│   │   └── admin-diff/             # URL 駆動の差分台架（Go リファレンス実装と対拍。corpus/除外/compose を同梱）
│   ├── sql/                        # デモデータ SQL（既定データは起動時シード。シードを sql/ で探さないこと）
│   └── apps/
│       └── admin/                  # 唯一のプロダクトアプリケーション：1 crate、1 バイナリ
│           ├── api/                # アプリの契約ワークスペース（1 buf.yaml + 1 buf.lock）
│           │   ├── protos/         #   admin 契約ツリー（上流同期の着地点、MANIFEST ゲート）
│           │   ├── fork/protos/    #   fork モジュール契約ツリー（fork 自有、自由編集）
│           │   ├── sync-protos.sh  #   契約同期・検証スクリプト
│           │   └── gen-artifacts.sh#   fork 面の TS クライアントと OpenAPI 成果物生成
│           ├── configs/            #   実行時 yaml 5 種（server/auth/data/oss/logger、ディスク読込で反映）
│           ├── src/
│           │   ├── main.rs         #   アセンブリ：移行 → シード → route packs → cron/sse/tasks（モジュール 4 行）
│           │   ├── proto/          #   契約フェース（生成物：型 / プール / face ごとの gen）
│           │   ├── admin/          #   上流同期マシンルーム：サービス + データ層 + ルートエッジ + 監査（fork は読むだけ）
│           │   └── modules/        #   fork が所有するすべて（template の copy-rename で開始）
│           └── tests/              #   ワイヤ契約ガード + モジュールガード + 等価ガード
├── frontend/
│   ├── README.md                   # フロントエンドディレクトリの説明（無改変契約とスナップショット規律）
│   └── admin/                      # 三択フロントエンド（react / vue-element / vue-vben、スナップショット + 双マニフェスト）
│       └── brand/                  # ブランドオーバーレイ（ロゴ / favicon / ログイン画面素材とコピー）
├── docs/                           # プロジェクトドキュメント（tutorial / 索引 README / logging / binding-spec / development-plan / operator-matrix / brand / diagrams / screenshots）
├── .github/workflows/              # CI（契約同期ゲート + 3 フロントエンドスナップショットゲート + fmt / clippy / test）
├── CONTRIBUTING.md                 # コントリビューションガイド（契約同期の規約、所有権ルール、コミット規約）
├── SECURITY.md                     # セキュリティポリシーと脆弱性報告
└── LICENSE                         # MIT
```

所有権を一言で：**上流同期が着地するのは `src/admin/` と `api/protos/` のみ。あなたが書くコードはすべて `src/modules/`、`api/fork/protos/`、そして `main.rs` のアセンブリ行の中に。**

---

## アーキテクチャ

### 契約駆動の生成チェーン

Protobuf が唯一の API 契約：ルート、エラーステータステーブル、サービスインターフェース、マウントグルーはビルド時に契約から決定論的に生成され、TypeScript クライアントも同じ契約から `api/gen-artifacts.sh` が生成する —— fork 面の成果物はコミットし、admin 面は上流スナップショットと互換性検査する。リポジトリに手書きルートは 1 本もなく、契約を 1 か所変えればバックエンドと 3 クライアントが同時に追従する。

```text
backend/apps/admin/api/protos/   proto 契約・admin ツリー（唯一の事実源、MANIFEST ゲート、手編集禁止）
backend/apps/admin/api/fork/     fork モジュールツリーの proto 契約（fork 自有、自由編集）
        │  1 つの buf ワークスペースが 1 つの注釈ディスクリプタへコンパイル（1 プール、1 パッケージ 1 型）
        ▼
backend/apps/admin               build.rs がビルド時に生成（crate::proto フェース）
        ├── ROUTES ルートテーブル（additional_bindings を含む）
        ├── エラーステータステーブル（reason → HTTP ステータス対応）
        ├── サービス trait + マウントグルー
        └── protojson コーデック（ゴールデンテストで固定）
        ▼
backend/apps/admin/src/admin/    生成された trait に手書きサービス実装を接続（上流同期の着地点）
backend/apps/admin/src/modules/  fork のビジネスモジュール（template の copy-rename で開始）
frontend/admin/fork/             fork の TS クライアント + OpenAPI 成果物（gen-artifacts.sh 生成、上流スナップショットではない）
```

### 1 リクエストの経路

```text
ブラウザ → edge（CORS / リクエスト予算）→ バインディング層（protojson body + form query、束縛失敗は認証に先立って 400 を返す）
        → 認証ゲート（JWT RS256 検証 + Redis セッションチェック → テナントチェック → authz 認可評価）
        → 生成 handler → Service（ビジネスロジック）→ Repo（クエリ述語は Viewer から派生）
        → ストレージ層テナントルール（プラットフォームビューは全件 / テナントビューは tenant_id を強制 / システムビューはバイパス）→ PostgreSQL
```

これらの横断的関心事はビジネスコードには書きません：認証は認証ゲート、行レベル分離は Viewer 派生のクエリ述語、フィールドレベル権限はレスポンストリミング、6 種類の監査はミドルウェア層です。ビジネスコードからは見えませんが、どのリクエストもそこを通ります。

### 1 ライフサイクル、4 つの transport

| チャネル | ポート | 用途 |
|------|------|------|
| REST | :7788 | 管理面ルートのすべて |
| SSE | :7789 `/events` | 社内メッセージ / 通知のサーバープッシュ、ストリームはユーザー帰属で検証、接続は独立に認証 |
| タスク worker | —（リスニングポートなし） | Postgres キューを消費：メッセージブロードキャストの扇出、タスクシステムのジョブ（`backup` / `broadcast_message` / `script_task` は現状トリガーとペイロードの記録のみ）などの非同期ジョブ |
| cron プロデューサー | —（リスニングポートなし） | 周期タスク投入：テナント期限スキャン、監査アーカイブ、sys_tasks テーブル駆動のユーザータスク |

### 生成物と手書きコード

| 位置 | 生成方式 | 手編集可否 |
|------|---------|---------|
| `backend/apps/admin/api/protos/**` | `sync-protos.sh` が契約ソースから同期（MANIFEST ゲート） | ❌ ソース変更後に再同期 |
| `backend/apps/admin/api/fork/protos/**` | fork 自有の契約ツリー | ✅ モジュールの契約面 |
| `apps/admin/src/proto` の生成面 | `build.rs` がビルド時に決定論的に再生成 | ❌ |
| フロントエンド `src/api/generated/**` | 契約から生成された TypeScript クライアント | ❌ |
| `apps/admin/src/admin/services/**`、`apps/admin/src/admin/data/**` | 手書きのビジネスロジックとデータ層（上流同期の着地点） | fork は読むだけ |
| `apps/admin/src/modules/**` | fork のビジネスモジュール | ✅ |

層ごとの詳しい解説は[チュートリアル第 1 章：アーキテクチャ概観](./docs/tutorial/01-architecture-overview.md)を参照。

---

## 現在の進捗

プロジェクトは [docs/development-plan.md](./docs/development-plan.md) のフェーズに沿って進行している。契約サーフェスは完了、サービス実装はモジュール単位で漸進的に展開中。

**完了済み**

- 契約パイプライン：proto 同期（MANIFEST ゲート + ドリフト検知）→ 注釈ディスクリプタ → ビルド時の決定論的生成（ルート / エラーステータステーブル / サービスインターフェース / マウントグルー）
- REST :7788 アセンブリ：309 ルート、8 エンドポイントの認証不要ホワイトリスト、JWT RS256 認証ゲート、CORS、統一 4 フィールドエラーエンベロープ（code / reason / message / metadata）
- コーデック整合：protojson のリクエスト束縛とレスポンス出力（64 ビット整数の文字列化、presence 省略、well-known 型セマンティクス）、ゴールデンテストで固定
- 実サービス実装が組織 / 権限 / 認証 / メッセージ / 監査 / 監視の全ドメインをカバー、さらに ce8ab49 vintage で移植された新ドメイン：OIDC SSO シングルサインオンとテナントホワイトラベル、通知設定とテンプレート、チャネル拡張（39 EXT チャネルの schema レジストリ + settings 保存）、監視アラート（しきい値エバリュエータ + クールダウン/リカバリの状態機械）、システムタスク巡検、BI ダッシュボード（楽観ロック + 内蔵テンプレート）、印刷テンプレート（サーバーサイド HTML→PDF レンダリング）、AI 全域（プロバイダ / 会話 / メッセージ / 使用量 / ナレッジベース RAG / Agent グラフエンジン / コンテンツ生成）
- 承認フローエンジン：フレームワークリポジトリ [rushwind-flow](https://github.com/tx7do/rushwind) がトークン状態機械・グラフ走査・ゲートウェイ・サブプロセス意味論を担い（第三者依存ゼロ）、本リポジトリはホスト側 SPI アダプタを書く——プロセス定義（デザイナのキャンバス JSON、公開前にエンジンが全量検証）、申請提出、承認（承認 / 却下 / 転送 / 追加承認）、撤回、自分の保留 / 完了 / 起案、承認委任、休暇申請のサンプル業務。エンジンはロックフリーでインスタンス単位に直列化、永続化が状態機械を駆動。毎時巡回が 24h で催促、72h でエスカレーション
- NL2SQL（スマートデータ照会）は明示的に NOT_IMPLEMENTED を宣言：4 層の読み取り専用ガードチェーン（テーブルホワイトリスト / LIMIT クランプ / ステートメント読み取り専用検証 / テナント事後 fail-closed）が全体として揃うまで、生成 SQL の実行は解放しない

**進行中**

- 発信配信：EXT チャネルの sender が未実装、アラートの周期スキャンとユーザーの希望言語でレンダリングするトランザクションメールも未対応
- SSE プッシュ：メッセージ管理の送信面は接続済み、通知ルール / アラートトリガー面とブロードキャストキューの扇出は未対応
- 監査保持：データアクセスの収集面が未配線（テーブルと読み取り面は用意済み）、アーカイブエクスポートと期限パージはプレースホルダ
- バックアップ実行器：`backup` タスク種別は作成・cron スケジュール可能だが、worker は実際のバックアップを実行しない
- ファイルアップロードのナレッジベース投入（UploadDocFile）

---

## スクリーンショット

<table>
    <tr>
        <td><img src="./docs/screenshots/console-login.png" alt="ログイン画面"/></td>
        <td><img src="./docs/screenshots/console-dashboard.png" alt="ダッシュボード"/></td>
    </tr>
    <tr>
        <td><img src="./docs/screenshots/console-users.png" alt="ユーザー管理"/></td>
        <td><img src="./docs/screenshots/console-menus.png" alt="メニュー管理"/></td>
    </tr>
    <tr>
        <td><img src="./docs/screenshots/console-op-audit.png" alt="操作監査ログ"/></td>
        <td><img src="./docs/screenshots/console-online.png" alt="オンラインユーザー"/></td>
    </tr>
    <tr>
        <td><img src="./docs/screenshots/swagger-ui.png" alt="内蔵 Swagger UI"/></td>
        <td><img src="./docs/screenshots/redoc.png" alt="内蔵 ReDoc"/></td>
    </tr>
</table>

---

## 関連プロジェクト

- **[rushwind](https://github.com/tx7do/rushwind)** —— RushWind フレームワーク monorepo：http / http-binding / authn / transport-axum / gen-http などの crate、および承認フローエンジンコア rushwind-flow（第三者依存ゼロ）
- **[rust-utils](https://github.com/tx7do/rust-utils)** —— Rust ユーティリティライブラリ（`query_parser` など）

---

## コミュニティとコントリビューション

RushWind Admin への貢献を歓迎します。コード貢献、問題報告、セキュリティ脆弱性の提出方法は以下のドキュメントにまとめています：

- [コントリビューションガイド](./CONTRIBUTING.md) —— 開発環境、契約同期の規約、所有権ルール、コミット規約と PR フロー
- [セキュリティポリシー](./SECURITY.md) —— 脆弱性の報告フローと対象範囲
- [ドキュメント索引](./docs/README.md) —— チュートリアル層とリファレンス層の入口
- リリースノート：[v0.3.0](./docs/release-notes/RELEASE-NOTES-v0.3.0.md) · [v0.2.0](./docs/release-notes/RELEASE-NOTES-v0.2.0.md) · [v0.1.0](./docs/release-notes/RELEASE-NOTES-v0.1.0.md)

## 商用サポート

本プロジェクトは MIT でオープンソース、無料で使える —— これは変わらない。ドキュメントもデモも Issues も誰にでも開かれている。

それに加えて、エンタープライズ案件として評価しているなら、ドキュメントを読み込むより速い道がある：メンテナに相談すること。引き受けられる範囲：

- **プライベートデプロイ**：ミドルウェア・バックエンド・フロントエンドを横断した導入、チューニング、アップグレード計画の一気通貫
- **等保 2.0 適応**：内蔵の監査ログ、MFA、パスワードポリシーは等保 2.0 の技術要件に沿って設計済み。導入コンサルティングが可能（評価そのものの代替ではない）
- **カスタム業務モジュール**：スキャフォールド上での受託開発（バックエンド + 3 フロントエンドのいずれか 1 つ）
- **オンプレ AI**：ナレッジベース RAG（pgvector + ローカルモデル）など AI 機能のプライベートデプロイ

不具合報告・機能要望・使い方の質問は [Issues](../../issues) へ（公開の議論はより多くの人の役に立つ）。プライベートデプロイや受託開発などの商談は下記の連絡先へ。

## お問い合わせ

- WeChat（個人）：`yang_lin_bo`（備考：`rushwind-admin`）
- 公式サイト：<https://www.gowind.cloud/rushwind/intro.html#_1-3-rushwind-admin-%E4%BC%81%E4%B8%9A%E7%BA%A7%E5%90%8E%E5%8F%B0>

## 謝辞

[![JetBrains](https://resources.jetbrains.com/storage/products/company/brand/logos/jb_beam.svg)](https://jb.gg/OpenSource)

JetBrains に無料のオープンソースライセンスを提供いただき、感謝します。

## Star History

<a href="https://www.star-history.com/?repos=tx7do%2Frushwind-admin&type=date&legend=top-left">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=tx7do%2Frushwind-admin&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=tx7do%2Frushwind-admin&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=tx7do%2Frushwind-admin&type=date&legend=top-left" />
 </picture>
</a>

<div align="center">

**其疾如風。**——『孫子兵法』軍争篇

</div>
