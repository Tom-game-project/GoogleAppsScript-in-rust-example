# GAS Git Server — 技術資料 (アーキテクチャ・最適化・セキュリティ)

使い方は [README](../README.md) を参照してください。本書は内部構造・設計判断・ビルドパイプラインの解説です。
詳細なプロトコル/ストレージ解説は [`GAS_GIT_SERVER_JA.md`](GAS_GIT_SERVER_JA.md) / [`GAS_GIT_SERVER_EN.md`](GAS_GIT_SERVER_EN.md) にもあります。

## 概要

Rust (`wasm32-wasip2` WebAssembly Component) を Google Apps Script (GAS) の V8 ランタイム上で動作させるプロジェクトです。

- **`gitoxide` (`gix-*`) を用いた GAS Git Smart HTTP v1 サーバー実装** (`/<project_name>.git` の URL パスルーティング対応)
- **Google Drive (`DriveApp`) をデフォルトストレージとした複数 Git リポジトリ管理** (`GIT_DRIVE_FOLDER_ID` 内に複数の `<project_name>.git` を格納)
- **GAS オーバーヘッドを極小化する高速化実装** (packfile での保存による Drive API 呼び出し回数と容量の削減、Wasm リニアメモリ内での純粋 Rust Base64 処理、Release + LTO 最適化コンパイル)
- **Gleam + Lustre (MVU) によるブラウザ Web UI** (`web/src/gas_git_ui/`)
- **Python 製クライアントヘルパー `git-remote-gas`** (`gas::` プレフィックス)

### 処理の流れ

```text
git ──(gas:: remote helper)──► tools/git-remote-gas ──HTTPS──► GAS doGet/doPost (main.ts → httpHandler)
                                                                   │ JSON.stringify(e)
                                                                   ▼
                                       target/jco/*.js (jco 生成グルー) ──► Rust Wasm Component
                                                                   │ WIT import
                                                                   ▼
                                       js/*.ts (ホスト実装: DriveApp / CacheService / LockService …)
```

---

## ビルドパイプライン

```text
Gleam sources ──► dist/index.html ─────────────────────────────┐
Rust + WIT ──► *.wasm ──► target/jco/*.js ─┬─► dist/main.js ───┼─► make build-pack ─► clasp push
                                           └─► tsc --noEmit ───┤
appsscript.json ──► dist/appsscript.json ──────────────────────┘
```

- `Makefile` の各ターゲットは実ファイルで、前提条件はワイルドカードを使わず全ファイルを明示しています。ソース変更が無ければ 2 回目の `make` は何もしません（以前は `build-pack` が毎回 webpack を再実行していました）。
- 独立したブランチ（cargo / gleam / tsc / webpack）は GNU make 4 以上で自動的に並列実行されます（`make -j1` で無効化）。
- `dist/index.html` は Wasm に `include_str!` で埋め込まず、`clasp push` で GAS の HTML ファイル `index` としてアップロードし、実行時に `HtmlService.createHtmlOutputFromFile("index")` で読み込みます。
  - Wasm が約 95 KB 小さくなり（= 毎リクエストの Base64 デコードと `WebAssembly.Module` コンパイルが軽くなる）、UI の変更で Rust の fat LTO 再リンクが走らなくなりました。
- jco の `--map` はホスト実装を `../../js/*.ts` から直接参照するため、`target/jco` へのコピーは不要です。
- webpack は `ts-loader` の `transpileOnly` を使用し、型検査は `tsc --noEmit` を並列ステップで 1 回だけ実行します（型エラーは従来どおりビルド失敗になります）。webpack の filesystem キャッシュは `gas-webpack-plugin` の依存がシリアライズできず効かないため使用していません。
- webpack / cargo は内容が同じだと出力ファイルを書き換えないため、Makefile で `touch` してタイムスタンプを揃えています（これが無いと毎回再実行＝relink されます）。
- cargo は `--locked`、`make setup` は `pnpm install --frozen-lockfile` を使用し、ロックファイル通りの依存のみでビルドします。
- **BigInt はネイティブのまま**です。以前は `babel-plugin-transform-bigint-to-jsbi` で BigInt を JSBI に置き換えていましたが、GAS の V8 がネイティブ BigInt と Wasm の i64 ⇄ BigInt 連携（両方向）に対応していることを実機で確認したため外しました。
  - JSBI が入っていると、Wasm から来るネイティブ BigInt（u64 引数や `DataView.getBigUint64` の値）に JSBI の関数を使うことになり、例外になるか、黙って誤った値になっていました。これで `wasi:random` の `get-random-u64` / `get-insecure-seed`、時差がマイナスのタイムゾーンでの `utc-offset`（`-1n` が `NaN` になっていた）などが壊れていました。
  - ただし GAS の保存時の構文チェック（`clasp push`）は BigInt リテラル `1n` を拒否します（`ParseError: Unexpected token ILLEGAL`。実行環境の V8 は対応している）。`tools/babel-plugin-bigint-literals.cjs` がリテラルを `BigInt("1")` 呼び出しに書き換えます。値も演算もネイティブのままです。
  - 再発防止として、`make test-access` の `tools/test_bigint_boundary.cjs` が次を確認します: バンドルに JSBI が無いこと、BigInt リテラル（と数値区切り `1_000`）が残っていないこと（バンドルを構文解析して確認）、64 ビット値が境界をまたぐ経路が動くこと。

### 計測値 (16 コア Linux, release)

| シナリオ | 変更前 | 変更後 |
| :--- | ---: | ---: |
| 変更なしで `make` | 9.6 s | 0.01 s |
| Gleam (UI) を変更 | ~20 s (Rust 再リンク + jco + webpack) | 2.3 s |
| `main.ts` を変更 | ~10 s | 6.9 s |
| Rust を変更 | ~20 s | 14.8 s |

| 成果物 | 変更前 | 変更後 |
| :--- | ---: | ---: |
| `*.wasm` | 868 KB | 774 KB |
| `dist/main.js` | 1,630 KB | 1,487 KB |

### さらに高速化・小型化する場合の選択肢（未適用）

| 選択肢 | 効果 | 採用しなかった理由 |
| :--- | :--- | :--- |
| `opt-level = "z"` | Wasm -4% (868→834 KB) | inflate / deflate / SHA-1 のループ最適化が弱まり push/clone の CPU 時間が増える。GAS は 6 分制限があるため `"s"` を維持 |
| Babel のターゲットを ES2020 にする | バンドル縮小・ビルド短縮（jco の async / class などを古い構文に変換しなくなる） | BigInt は実機で確認済みのため JSBI 変換は外した（下記）。他の構文は実機での保存・実行の確認が必要なため保留 (`babel.config.json`) |
| `wasm-tools strip` で `component-name` セクション (約 19 KB) を除去 | Wasm -2.5% | jco 出力への影響を実機で検証できていないため保留 |
| 開発中は `make BUILD=debug` | Rust の LTO を省略し反復を高速化 | 既存機能。成果物は大きく遅いので配布には使わない |

---

## セキュリティ対策

| 箇所 | 対策 |
| :--- | :--- |
| PACK / delta 解析 (`unpack_pack_v2`, `apply_git_delta`) | 範囲外読み出し・整数オーバーフロー・可変長整数のシフト溢れをすべてエラー化（以前は panic → Wasm trap）。オブジェクト/delta 結果サイズを 64 MiB に制限し、ヘッダ値による巨大確保を防止。宣言サイズより短い zlib ストリームは拒否（以前は 0 埋め） |
| `git-receive-pack` | LockService の取得失敗時は push を拒否（以前は無視して続行）し RAII で確実に解放。ref 更新は `git receive-pack` と同じ厳密な compare-and-swap（作成時に既存 ref があれば拒否）。`refs/` 以外の更新拒否、新しい tip オブジェクトの存在確認、広告していた `atomic` を実装。`refs.json` 書き込みは 1 push 1 回 |
| Web UI / ブラウザ表示 | `X-Frame-Options` を `ALLOWALL` から既定値に変更（クリックジャッキング対策） |
| `GET ?action=create_repo` | 廃止（`<img src>` 等による CSRF でリポジトリが作成できた）。UI は `google.script.run` / POST を使用 |
| `per_page` | 上限 500 |
| `wasi_showcase_example` | スクリプトプロパティ（秘密情報を含み得る）の値をログに出さない |
| `git-remote-gas` | Bearer トークン / Cookie はリダイレクト先が設定したオリジンか `https://*.google.com` の場合のみ送信（Cookie は `https://*.googleusercontent.com` にも送信）。任意ホストや平文 HTTP への漏洩を防止。認証キャッシュは最初から `0600` で作成 |

| オブジェクトのキャッシュ | CacheService のキーをリポジトリの Drive フォルダー ID で分ける（`gobj2:<folder_id>:<oid>`）。別のリポジトリや、削除後に同じ名前で作り直したリポジトリから、キャッシュ経由で他のオブジェクトが見えない |
| ブランチ保護 / fork | receive-pack で ref ごとに判定（早送りかどうかは祖先を辿って確認）。拒否した ref は `ng` で報告。既定ブランチ（HEAD）の削除は常に拒否 |
| アクセス制御 | 全ルート（Git Smart HTTP・`?action=` API・コミットブラウザ・Web UI の初期状態・`google.script.run` の全関数）で呼び出し元を識別し、リポジトリごとの read / write を確認。読めないリポジトリは「存在しない」と同じ応答。詳細は [ACCESS_CONTROL.md](ACCESS_CONTROL.md) |
| `google.script.run` | 訪問者が任意のグローバル関数を呼べるため、エディタ用の `git_init_repo` / `git_issue_owner_token` と GAS API サンプルは Google セッションのオーナー以外を拒否（以前は誰でもリポジトリを作成できた） |

Web アプリは `appsscript.json` で `"access": "MYSELF"` としているため、既定ではデプロイしたユーザー以外はアクセスできません。公開する場合は、先に管理画面でユーザーと権限を登録します（[ACCESS_CONTROL.md](ACCESS_CONTROL.md)）。ACL が空なら、公開してもオーナー以外は何もできません。

---

## GAS 上のオーバーヘッドを削減する主な最適化

1. **packfile による保存 (Drive API 呼び出しと容量の削減)**:
   - 本物の Git のように「Git オブジェクト 1 個ごとに `DriveApp.createFile` を 1 回呼ぶ」方式は採りません。push された PACK を種類別の packfile（`pack-<pack-sha1>-commit.pack` / `-tree.pack` / `-blob.pack`）と索引 `pack-<pack-sha1>.idx` にして保存します。
   - Drive への書き込みは push 1 回（`git-remote-gas` の分割 push ではチャンク 1 つ）あたり最大 4 ファイルで、オブジェクト数に依存しません。
   - クライアントが送った差分（delta）をそのまま保存するので、Git 本来の packfile と同程度の容量に収まります。以前の形式（オブジェクトごとに zlib 圧縮し Base64 で JSON に入れる）は差分を捨てていたため、このリポジトリの履歴では約 4 分の 1（3.1 MB → 785 KB、既定の分割設定で push した場合）になりました。差分は分割 push のチャンク（既定 2,500 オブジェクト・5 MB）の中でだけ効くため、履歴全体を 1 つの packfile にした `git gc` 後のサイズよりは大きくなります。
   - バイナリーは Latin-1 の文字列として保存します（Base64 より 25% 小さく、読み書きの速さは同程度。GAS 上で計測）。
   - 種別ごとに分けているため、コミット履歴の表示はコミットの packfile だけ、ディレクトリ一覧は Tree の packfile と索引まで読めば済みます。Blob の packfile は中身が必要なときだけ開きます。
   - 保存形式とキャッシュの詳細は [`GAS_GIT_SERVER_JA.md` の 1.2〜1.4](GAS_GIT_SERVER_JA.md#12-google-drive-上の保存形式) を参照してください。
2. **純粋 Rust によるリニアメモリ内 Base64 処理**:
   - `gas:utilities` 経由のホスト（JS）呼び出しや `Array.from` によるヒープアロケーションを排除し、Wasm リニアメモリ内の `base64::engine::general_purpose::STANDARD` で高速処理します。
3. **コンパイラ最適化とリリースプロファイル (`Cargo.toml`, `Makefile`)**:
   - `Makefile` のデフォルトビルドを `BUILD ?= release` に設定。
   - `Cargo.toml` に `[profile.release]`（`opt-level = "s"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"`）を追加し、Wasm バイナリサイズを削減して GAS V8 ランタイム上でのロード・実行速度を最大化しました。

---

## WIT world 構成 (`wit/`) と依存の強制

world は **コマンド／サービス単位** に分かれています。各 world はそのサービスが実際に使う GAS / WASI の機能だけを `import` し、そのサービスの関数だけを `export` します。`wit/deps/` のパッケージは「使える部品の一覧」で、どこかの world が import したものだけがコンポーネントの import になります。

**1 つの world = 1 つの Rust クレート**です（`crates/`）。各クレートの `[package.metadata.gas] world` が実装する world を表します。

| world | export (interface) | import (ホスト機能) | 用途 / GAS グローバル関数 | クレート |
| :--- | :--- | :--- | :--- | :--- |
| `git-storage` | なし | Drive, Properties, Cache, Logger, `wasi:clocks/system-clock` | Git ストレージ層 (`GasGitStore`) | `crates/git-storage` |
| `git-auth` | なし | Properties, Cache, Session, Utilities, `wasi:clocks/system-clock` | 呼び出し元の識別と権限判定 (`Access`)、トークン・ログインコード ([ACCESS_CONTROL.md](ACCESS_CONTROL.md)) | `crates/git-auth` |
| `git-repo-query` | なし | git-storage + ScriptApp | 一覧・作成・コミット一覧・差分の JSON、`/exec` URL | `crates/git-repo-query` |
| `git-http-service` | `http-handler` (`do-get`, `do-post`) | git-repo-query + git-auth + ContentService, HtmlService, LockService | `doGet` / `doPost` (Git Smart HTTP, Web UI, コミットブラウザ, `?action=` API) | `crates/git-http` |
| `git-repo-api-service` | `repo-api` (`list-repos`, `create-repo`, `get-commits`, `get-commit-detail`, `create-fork`) | git-repo-query + git-auth + LockService（fork の ref 作成を push と排他） | `git_list_repos`, `git_create_fork` などの `google.script.run` API | `crates/git-repo-api` |
| `git-admin-command` | `repo-admin` (`init-repo`, `issue-owner-token`) | git-storage + git-auth | `git_init_repo`, `git_issue_owner_token`（Google セッションのオーナーのみ） | `crates/git-admin` |
| `git-login-service` | `auth-api` (`whoami`, `request-login-code`, `verify-login-code`, `logout`, 自分のトークン) | git-auth + MailApp | `git_auth_*`（Gmail のログインコード） | `crates/git-login` |
| `git-access-admin-service` | `access-admin` (ユーザー・公開範囲・ブランチ保護・停止 / 失効・設定・トークン) | git-auth + MailApp + ScriptApp | `git_admin_*`（管理画面、管理者のみ） | `crates/git-access-admin` |
| `*-examples-command` (8 個) | `basic-examples`, `drive-examples`, … | それぞれのサンプルが使う 1〜2 サービスのみ | `aaa`, `spreadsheet_example`, … | `crates/examples/*` |
| `git-server` / `examples` / **`gas-app`** | 上の和 | 上の和 | **`gas-app` が既定でデプロイする world** | ルートクレート（ロジックなし、リンクするだけ） |

### 宣言していない機能を使うとビルドが失敗する仕組み

| 抜け道 | 検出するもの | 結果 |
| :--- | :--- | :--- |
| world に無い interface を呼ぶ（例: admin から HtmlService） | **rustc**: クレートには自分の world のバインディング（`crate::wit`）しか生成されないため、パスが存在しない | `cannot find gas in wit` でコンパイルエラー |
| より広い world のクレートに依存して呼ぶ（例: admin → repo-query → ScriptApp） | **`tools/wit-world-check`**: 各クレートを単独のコンポーネントとしてリンクし、実際の import / export を world の宣言と照合 | `imports gas:script-app/... which world git-admin-command does not declare` |
| 手書きの `extern` で import を宣言する | **rustc**: 全クレートが `#![deny(unsafe_code)]`（`unsafe` はバインディング生成と `export!` のモジュールだけ）。`allow` で回避しても単独リンク時に `wasm-component-ld` が失敗し、そこを通っても wit-world-check が検出 | コンパイル / リンクエラー |
| `std` 経由でホスト機能を使う（`std::env::var`, `Instant::now`, `println!`, 乱数シードの `HashMap::new`, `std::fs` …） | **clippy** (`clippy.toml` の `disallowed-methods/types/macros` を deny)。これらが使う WASI 0.2 import は std ランタイムが常にリンクするため、import の照合では区別できない | clippy エラー |
| export の取り違え・追加 | wit-world-check（export も world の宣言と照合） | エラー |

- 検査は `make`（`build-pack`）と `make check` の一部として毎回実行され（`make check-worlds` で単独実行）、違反があると push まで進みません。検査用のビルドは `target/world-check`（LTO なしの `world-check` プロファイル）で行うので、本番ビルドや jco / webpack と並列に走ります。
- 例外はコードに明示します。現在の例外は `wasi_showcase_example`（std の stdout/stderr が GAS で動くことを示すサンプル）の `#[expect(clippy::disallowed_macros)]` のみです。
- 依存の強制に合わせて、`get_env_or_script_property` の `std::env::var` を削除しました。GAS ではこの値がスクリプトプロパティそのもの（JS 側が呼び出しごとに全プロパティを取得していた）なので、`PropertiesService` の参照を重複させていただけでした。
- 上位の層は、下位の層のバインディングを `with` で共有します（`GasFolder` などの型がクレート間で同一になり、グルーコードも重複しません）。

### その他

- **ビルドする world の選択**: Cargo feature `examples`（既定で有効）で `gas-app`、`--no-default-features` で `git-server`（サンプルのクレートをリンクしない）になります。`make EXAMPLES=0` は Rust・jco・webpack（`examples.ts` を除外）・型検査（`tsconfig.git-server.json`）・world 検査をすべて Git サーバーのみの構成に切り替えます。`BUILD` / `EXAMPLES` の値は `target/.build-config` に記録され、変わったときだけ再ビルドされます。
- **JS 側**: jco は export interface ごとに名前空間を出力します（`httpHandler.doGet`, `repoApi.listRepos`, `basicExamples.scream` …）。`main.ts` が Git サーバーの、`examples.ts` がサンプルの GAS グローバル関数を登録します。
- **依存の削減**: 以前の `my-world` は MailApp / GmailApp / CalendarApp / DocumentApp / Session / `gas:math` / `wasi:logging` / `wasi:random/insecure` / `wasi:cli/exit`・`terminal-*`（0.3.2）も import していましたが、どのコードも使っていなかったため、どの world にも含めていません（パッケージと `js/` のホスト実装は残してあるので、必要になった world に `import` を 1 行足せば使えます）。
- **新しい機能を足すとき**: interface と world を `wit/` に作り、必要なホスト機能だけを import します。次にその world を実装するクレートを `crates/` に作り、`[package.metadata.gas] world` を書きます。最後に、ルートクレートに依存を追加し、`gas-app`（または `git-server`）に `include` します。

| 構成 | Wasm コア | `dist/main.js` | 主な import |
| :--- | ---: | ---: | :--- |
| `make`（`gas-app`） | 1,006 KB | 1,922 KB | Git サーバー + サンプル (Spreadsheet, UrlFetch, Utilities, example-resource, WASI 乱数・タイムゾーン・環境変数) |
| `make EXAMPLES=0`（`git-server`） | 963 KB | 1,739 KB (-10%) | Drive, Properties, Cache, Logger, ContentService, HtmlService, ScriptApp, LockService, Session, MailApp, Utilities, `wasi:clocks/system-clock` |

アクセス制御（`git-auth` / `git-login-service` / `git-access-admin-service`）の追加で Wasm コアは約 186 KB（+24%、`gas-app` で 784 → 970 KB）、ブランチ保護・fork・即時停止でさらに約 36 KB 増えました。大半は ACL の各レコード型ごとに生成される serde / `BTreeMap` のコードで、1 か所に集中した大きな要因はありません。
（クレート分割前と比べると、クレート境界でインライン化の位置が変わるため約 0.8% 大きくなっています。`wasi:io` / `wasi:cli/std*` / `monotonic-clock` などの WASI 0.2 import は Rust 標準ライブラリのランタイムが wasm32-wasip2 で常に追加するもので、world には書きません。）

---

## 収録されている Google Apps Script WIT パッケージ一覧 (`wit/deps/`)

| パッケージ名 | ディレクトリ | 対応する Google Apps Script API |
| :--- | :--- | :--- |
| `gas:logger@0.1.0-alpha` | `google-apps-script-logger-0.1.0-alpha` | `Logger` (`log`, `clear`, `getLog`) |
| `gas:drive-app@0.1.0-alpha` | `google-apps-script-driveapp-0.1.0-alpha` | `DriveApp`, `File`, `Folder`, `Blob`, `User`, `FileIterator`, `FolderIterator` |
| `gas:property@0.1.0-alpha` | `google-apps-script-property-0.1.0-alpha` | `PropertiesService` (`ScriptProperties`, `UserProperties`, `DocumentProperties`) |
| `gas:spreadsheet-app@0.1.0-alpha` | `google-apps-script-spreadsheetapp-0.1.0-alpha` | `SpreadsheetApp`, `Spreadsheet`, `Sheet`, `Range` |
| `gas:content-service@0.1.0-alpha` | `google-apps-script-contentservice-0.1.0-alpha` | `ContentService`, `TextOutput`, `MimeType` |
| `gas:urlfetchapp@0.1.0-alpha` | `google-apps-script-urlfetchapp-0.1.0-alpha` | `UrlFetchApp`, `HTTPResponse` (`fetch`, `fetchAll`, `getRequest`) |
| `gas:utilities@0.1.0-alpha` | `google-apps-script-utilities-0.1.0-alpha` | `Utilities` (Base64, SHA/MD5/HMAC/RSA 署名, UUID, Gzip/Zip, CSV, `sleep`, `formatDate`) |
| `gas:html-service@0.1.0-alpha` | `google-apps-script-htmlservice-0.1.0-alpha` | `HtmlService`, `HtmlOutput`, `HtmlTemplate`, `HtmlOutputMetaTag` |
| `gas:cache-service@0.1.0-alpha` | `google-apps-script-cacheservice-0.1.0-alpha` | `CacheService`, `Cache` (`get`, `put`, `getAll`, `putAll`, `remove`, `removeAll`) |
| `gas:lock-service@0.1.0-alpha` | `google-apps-script-lockservice-0.1.0-alpha` | `LockService`, `Lock` (`tryLock`, `waitLock`, `hasLock`, `releaseLock`) |
| `gas:session@0.1.0-alpha` | `google-apps-script-session-0.1.0-alpha` | `Session` (`getActiveUser`, `getEffectiveUser`, `getScriptTimeZone`, `getActiveUserLocale`) |
| `gas:mail-app@0.1.0-alpha` | `google-apps-script-mailapp-0.1.0-alpha` | `MailApp` (`sendEmail`, `getRemainingDailyQuota`) |
| `gas:gmail-app@0.1.0-alpha` | `google-apps-script-gmailapp-0.1.0-alpha` | `GmailApp`, `GmailThread`, `GmailMessage`, `GmailDraft`, `GmailLabel` |
| `gas:calendar-app@0.1.0-alpha` | `google-apps-script-calendarapp-0.1.0-alpha` | `CalendarApp`, `Calendar`, `CalendarEvent`, `EventGuest` |
| `gas:document-app@0.1.0-alpha` | `google-apps-script-documentapp-0.1.0-alpha` | `DocumentApp`, `Document`, `Body`, `Paragraph`, `Table`, `TableRow`, `TableCell`, `Text` |
| `gas:script-app@0.1.0-alpha` | `google-apps-script-scriptapp-0.1.0-alpha` | `ScriptApp`, `Trigger`, `AuthorizationInfo` (`getOAuthToken`, `getScriptId` 等) |
| `gas:math@0.1.0-alpha` | `math-0.1.0-alpha` | `Math.random`, 乱数バイト生成 |

---

## 公式 WASI プロポーザル (`wit/deps/wasi-*`) の対応状況

| WASI パッケージ (`wit/deps/`) | インターフェース | GAS での対応状況 | 実装ファイル (`js/`) & 備考 |
| :--- | :--- | :---: | :--- |
| **`wasi:random@0.3.2`** (`wasi-random`) | `random`, `insecure`, `insecure-seed` | **実装済** | `js/wasi-random.ts` — `Utilities.getUuid()` + `Utilities.computeDigest(SHA_256)` による暗号論的擬似乱数生成および `Math.random()` |
| **`wasi:clocks@0.3.2`** (`wasi-clocks`) | `types`, `system-clock`, `timezone` | **実装済** | `js/wasi-clocks.ts` / `js/wasi-wall-clock.ts` — `Date.now()`、`Session.getScriptTimeZone()`、`Utilities.formatDate()` による実タイムゾーン・UTCオフセット計算 |
| **`wasi:clocks@0.3.2`** (`wasi-clocks`) | `monotonic-clock` (`now`, `get-resolution`) | **実装済 (同期部)** | `js/wasi-monotonic-clock.ts` — 非減少モノトニック時刻を提供。非同期タイマー待機 (`wait-for`, `wait-until`) は `WasiNotImplementedError` |
| **`wasi:cli@0.3.2`** (`wasi-cli`) | `environment`, `exit`, `terminal-*` | **実装済** | `js/wasi-cli.ts` — `PropertiesService.getScriptProperties()` を環境変数 (`GIT_DRIVE_FOLDER_ID` 等) として提供。Rust 標準の `println!` / `eprintln!` は WASI 0.2 `getStdout`/`getStderr` (`js/wasi-io.ts`) 経由で `Logger.log` / `console.error` に出力 |
| **`wasi:logging`** (`wasi-logging-0.1.0-draft`) | `logging` | **実装済** | `js/log-host.ts` — レベル別に `console.debug` / `info` / `warn` / `error` へ出力 |
| **`wasi:filesystem@0.3.2`** (`wasi-filesystem`) | `types`, `preopens` | **未実装通知** | `js/wasi-filesystem.ts` — GAS にはローカル POSIX ファイルシステムが存在しないため `WasiNotImplementedError` を送出（`gas:drive-app` の利用を案内） |
| **`wasi:sockets@0.3.2`** (`wasi-sockets`) | `types`, `ip-name-lookup` | **未実装通知** | `js/wasi-sockets.ts` — GAS は生の TCP/UDP ソケット・直接 DNS 解決を提供しないため `WasiNotImplementedError` を送出 |
| **`wasi:http@0.3.2`** (`wasi-http`) | `types`, `client`, `handler` | **未実装通知** | `js/wasi-http.ts` — 非同期ストリーム `stream<u8>` 前提のため `WasiNotImplementedError` を送出（`gas:urlfetchapp` / `gas:content-service` の利用を案内） |
