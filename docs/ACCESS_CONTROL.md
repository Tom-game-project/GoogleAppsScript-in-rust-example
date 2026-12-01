# アクセス制御（公開デプロイ・Gmail による権限管理）

Web アプリを「全員」に公開しても、リポジトリを勝手に読み書きされないようにする仕組みです。
権限は **Gmail（Google アカウント）のメールアドレス** ごとに、管理画面から付与します。

- 既定は「オーナー以外は何もできない」です。ACL を何も設定しなければ、公開しても見えるのはオーナーだけです。
- 権限はリポジトリごとに `read`（clone / fetch / 閲覧）、`fork`（読み取り + 自分の fork への push）、`write`（push も可）があります。ほかに「リポジトリの作成」と「管理者」があります。
- リポジトリごとに **ブランチ保護**（force push・削除の禁止、push できる人の限定）を設定できます。
- 管理者は、ユーザーの **停止**・**トークンとセッションの失効**・**サーバー全体の読み取り専用化** をそれぞれ 1 クリックで行えます。どれも次のリクエストから効きます。
- Web UI へのログインは、Gmail に届く 6 桁のログインコードで行います。git からはアクセストークン（`gast_…`）を使います。

## 1. 公開するまでの手順

1. いつもどおり `make push` し、まず「アクセス: 自分のみ」のままデプロイします。オーナーは Google セッションで識別されます。
2. `/exec` を開き、ヘッダーの **「管理画面」** で次を設定します。
   - **ユーザー**: 使う人の Gmail アドレス、リポジトリごとの権限、作成可否
   - 必要なら **リポジトリの公開範囲**（`internal` / `public`）
   - 「保存時に招待メールを送る」をオンにすると、本人の Gmail に Web UI の URL と使い方が届きます。トークンは含めません。
3. GAS エディタの「デプロイを管理」で、アクセスできるユーザーを **「Google アカウントを持つ全員」**（推奨）または「全員」に変更します。実行ユーザーは **「自分」のまま**です。
   `appsscript.json` の `webapp.access` を `ANYONE` / `ANYONE_ANONYMOUS` にしても同じです。
4. 初回は、新しく使うサービス（Session, MailApp, Utilities）のために、GAS エディタで任意の関数を 1 回実行して再承認します。
5. **公開デプロイでは `make EXAMPLES=0` を推奨します。** GAS API のサンプル関数は Google セッションのオーナー以外からは実行できないようにしてありますが、公開する関数は少ないほど安全です。

> 「全員（匿名を含む）」で公開すると、Google セッションでオーナーを識別できない場合があります。そのときは GAS エディタで
> `git_issue_owner_token('laptop')` を実行し、実行ログに出たトークンで Web UI の「アクセストークンでログイン」から管理画面に入ってください。

## 2. 権限モデル

| 対象 | 内容 |
| :--- | :--- |
| オーナー | Web アプリの実行ユーザー（`Session.getEffectiveUser()`）。常にすべての権限を持ちます。レコードは編集できず、誰もロックアウトできません |
| 管理者 (`role: admin`) | ユーザー・公開範囲・設定・トークンの管理、全リポジトリの読み書き。**管理者ロールの付与・剥奪はオーナーだけ**ができます。他の管理者の編集・削除・トークン発行もオーナーだけです |
| ユーザー (`role: user`) | リポジトリごとの `read` / `fork` / `write`、`can_create_repos`（作成したリポジトリには自動で `write` が付きます） |
| 無効化 (`disabled`) | すべての権限とトークン・ログインセッションが即座に無効になります。public のリポジトリは匿名と同じく読めます |

リポジトリの公開範囲によって、許可がなくても読めるかどうかが決まります。`write` は必ずユーザーごとの許可が要ります。

| 公開範囲 | 読み取り | 書き込み |
| :--- | :--- | :--- |
| `private`（既定） | 許可したユーザーのみ | `write` を許可したユーザーのみ |
| `internal` | 有効な登録ユーザー全員 | 同上 |
| `public` | 誰でも（匿名・未登録の Google アカウントを含む） | 同上 |

- 読めないリポジトリは一覧に出ません。clone・閲覧・コミット取得の応答は「存在しない」場合と同じなので、名前を総当たりしてもリポジトリの有無はわかりません。
- Drive のフォルダー ID や URL は、管理者以外には返しません。

## 3. ブランチ保護

リポジトリごとに、ブランチ名のパターンに対してルールを設定します（管理画面の「ブランチ保護」）。

| 項目 | 既定 | 内容 |
| :--- | :---: | :--- |
| パターン | — | `main`、`release/*`（`*` は `/` を含まない）、`feature/**`（`**` は何でも）。`refs/` から書くと ref 名全体に一致（例: `refs/tags/v*` でタグを保護） |
| force push を許可 | しない | 早送り（fast-forward）でない更新を拒否 |
| 削除を許可 | しない | ブランチの削除を拒否 |
| push できる人を限定 | しない | オンにすると、管理者と「許可するメール」に挙げた人だけが push できる |
| 管理者にも適用 | しない | オンにすると、オーナー・管理者もこのルールに従う |

- push の各 ref を、サーバーが受け取った時点で判定します。拒否された ref は、git に `protected branch (main): force push is not allowed` のような理由付きで表示されます。他の ref はそのまま更新されます（`--atomic` なら全体が拒否されます）。
- 早送りかどうかは、新しいコミットから親を辿って古いコミットに届くかで判定します。辿るのは最大 5 万コミットで、超えると force push とみなします。
- ルールがなくても、`HEAD` が指すブランチ（既定ブランチ）は削除できません。
- ルールは fork の領域（`refs/heads/forks/…`）には効きません。

## 4. fork（ユーザーごとの作業領域）

GitHub の fork のように、各ユーザーが本体を汚さずに作業する場所です。ただし **別のリポジトリはコピーしません**。同じリポジトリの中に、ユーザーごとのブランチ領域を作ります。

```
refs/heads/forks/<メールアドレス>/<ブランチ>      例: forks/alice@gmail.com/main, forks/alice@gmail.com/topic
```

- リポジトリを丸ごとコピーすると、fork のたびに Drive の容量を使います。ブランチ領域なら Git オブジェクトは本体と共有されるので、増えるのは fork に新しく push した分だけです。
- 本体への取り込みも、同じリポジトリの中なので `git merge origin/forks/alice@gmail.com/topic` だけで済みます。
- `fork` 権限のユーザーは、本体のブランチには push できず、自分の `forks/<自分のメール>/` の下にだけ push できます。自分の領域では force push と削除も自由です。
- 他人の fork 領域には、`write` 権限の人も push できません。できるのは本人と管理者だけです。
- Web UI の **「Fork を作成」** を押すと、既定ブランチの先頭を指す `forks/<メール>/main` を作り、作業用のコマンドを表示します（API: `git_create_fork`）。作成は ref を 1 つ追加するだけです。
- fork のブランチは、そのリポジトリを読める人全員に見えます（GitHub の公開 fork と同じ）。
- 取り込みの流れ: 作業者が fork に push → `write` 権限の人が `git fetch` して確認し、`main` に merge して push。プルリクエストの画面はまだありません。

```bash
git fetch origin
git switch -c forks/alice@gmail.com/main origin/forks/alice@gmail.com/main
git commit ...
git push origin HEAD:forks/alice@gmail.com/main          # 新しい作業ブランチなら HEAD:forks/alice@gmail.com/topic
```

## 5. 権限をすぐに剥奪する

ACL はリクエストのたびにスクリプトプロパティから読み直すので、管理画面の操作は次のリクエストから効きます。Web アプリの再デプロイは不要です。

| 操作（管理画面のユーザー一覧） | 効果 | 元に戻す |
| :--- | :--- | :--- |
| **停止** | そのユーザーのすべての権限を止める。トークン・ログインセッションも、停止中は使えない | 「再開」（トークンはそのまま使える） |
| **トークン・セッションを失効** | アクセストークンをすべて削除し、ログイン中のセッションを無効にする（権限の設定は残る） | 本人が再ログインしてトークンを発行し直す |
| **削除** | ユーザーとトークンを削除する | もう一度登録する |
| **リポジトリの削除**（管理画面の下部） | Drive のフォルダー（オブジェクト・ブランチ・fork を含む）をゴミ箱に移し、全ユーザーのそのリポジトリへの権限・公開範囲・ブランチ保護を消す。同じ名前で作り直しても、前のリポジトリの権限やキャッシュは引き継がない。読み取り専用モード中でも実行できる（容量を空けるため） | 30 日以内なら Google Drive のゴミ箱から復元（権限は付け直しが必要）。**ゴミ箱を空にするまで Drive の容量は空かない** |
| 設定「**読み取り専用モード**」 | 全員（オーナーを含む）の push・リポジトリ作成・fork を止める。閲覧と clone は続けられる。Drive の容量が足りなくなったときの緊急停止用 | 設定をオフにする |

- すでに処理中の push（1 リクエスト）は最後まで実行されます。分割 push は、次のリクエストから拒否されます。
- 誰がいつ何をしたかは、監査ログに残ります（`user.suspend` / `user.resume` / `user.revoke` / `repo.protection` / `repo.fork` など）。

## 6. 呼び出し元の識別（認証）

| 方法 | 使う場面 | 仕組み |
| :--- | :--- | :--- |
| Google セッション | オーナー、同じ Google Workspace ドメインのユーザー | `Session.getActiveUser()`。実行ユーザーが「自分」の Web アプリでは、他の Gmail アカウントのアドレスは GAS から取得できません（空になる） |
| ログインコード → ログインセッション (`gass_…`) | Gmail ユーザーの Web UI | 登録済みアドレスに 6 桁のコードを MailApp で送り、照合したらセッションを発行します（既定 6 時間、CacheService）。ブラウザの `sessionStorage` に保持し、`google.script.run` の第 1 引数で送ります |
| アクセストークン (`gast_<id>_<secret>`) | git (`git-remote-gas`)、Web UI | 管理画面か「アカウント」画面で発行します（既定の上限 365 日）。git はクエリパラメーター `access_token` で送ります |

- 資格情報が無効（期限切れ・失効・ユーザー無効化）なら、Google セッションか匿名として扱い、Web UI にその理由を表示します。
- アクセストークンでログインしている間は、新しいトークンを発行できません。漏れたトークンから別のトークンを作られ、元のトークンを失効させても使われ続けるのを防ぐためです。
- `google.script.run` は、Web アプリの訪問者なら誰でもすべてのグローバル関数を呼べます。そのため、どの関数も呼び出し元を信用しません。エディタ用の `git_init_repo` / `git_issue_owner_token` とサンプル関数は、Google セッションのオーナー以外を拒否します。

### git の設定

```bash
# どれか 1 つ（上ほど優先）
export GAS_GIT_ACCESS_TOKEN=gast_...
git config remote.origin.gasAccessToken gast_...   # リポジトリ・リモートごと
git config --global gas.accessToken gast_...       # 全リポジトリ
```

- 「Google アカウントを持つ全員」で公開している場合でも、Google のログイン（`clasp login` のトークンなど）は Google の入口を通るためだけに使います。サーバーの権限は、上のアクセストークンで判定します。
- エラーメッセージに出す URL では、トークンを `***` に置き換えます。

## 7. 管理画面の設定

| 設定 | 既定 | 内容 |
| :--- | :---: | :--- |
| 読み取り専用モード | オフ | 上の「権限をすぐに剥奪する」を参照 |
| HTTP の書き込みにアクセストークンを必須にする | オフ | オンにすると、Google セッションだけで認証された HTTP 経由の push と `?action=create_repo` を拒否します。GAS は本人の操作と、他サイトがブラウザの Google ログイン（Cookie）を使って送らせた POST（CSRF）を区別できないためです。オーナーも git にトークンの設定が必要になります。Web UI（`google.script.run`、同一オリジンのみ）の操作には影響しません |
| ログインコードでのログイン | オン | オフにすると、Web UI にはアクセストークンか Google セッションでしか入れません |
| ユーザー自身のトークン発行 | オン | オフにすると、管理者だけがトークンを発行できます |
| ログインセッションの長さ | 6 時間 | 1〜6（CacheService の保持期間の上限が 6 時間） |
| トークンの最長有効日数 | 365 | `0` で無期限を許可 |

公開デプロイで、オーナーも git にトークンを設定できるなら、「HTTP の書き込みにアクセストークンを必須にする」をオンにすることを推奨します。

## 8. 保存場所と攻撃への対策

| データ | 保存先 |
| :--- | :--- |
| ユーザー / 公開範囲とブランチ保護 / 設定 / トークン | スクリプトプロパティ `acl:user:<email>` / `acl:repo:<name>` / `acl:settings` / `acl:token:<id>`（1 件 1 プロパティ。リクエストごとに `getProperties()` を 1 回呼ぶ） |
| 監査ログ | `acl:audit`（新しい 40 件、8 KB 以内） |
| ログインコード / セッション / 失敗回数 | スクリプトキャッシュ（キーはアドレスやトークンの SHA-256） |

- **トークン**は SHA-256 だけを保存します（`Utilities.computeDigest`）。照合は定数時間で行います。乱数は `Utilities.getUuid()` を 3 つ SHA-256 で混ぜて作ります（`wasi:random` の GAS 実装も同じ方式なので、import を増やさず Utilities を直接使います）。
- **ログインコード**は 10 分有効で、1 回だけ使えます。再送は 1 分後からです。1 つのコードは 5 回間違えると無効になり、同じアドレスで 6 時間に 10 回間違えると、その間はコードを送りません。未登録のアドレスにも同じ応答を返すので、登録の有無はわかりません。メールは登録済みのアドレスにしか送らないため、MailApp の 1 日の送信上限（無料アカウントで 100 通）を他人に使い切られることもありません。
- **監査ログ**には、ユーザーの追加・変更・削除・招待、公開範囲と設定の変更、トークンの発行と失効、ログイン、リポジトリ作成を記録し、管理画面に表示します。
- **ログアウト**すると、ブラウザに保存したコミット一覧と差分のキャッシュ（IndexedDB / Cache Storage / localStorage）を消します。同じブラウザを使う次の人が、権限のないリポジトリをキャッシュから読めないようにするためです。

## 9. 制限事項

- サーバーが返すコミットブラウザ（`/<repo>.git/<commit>/...` の HTML / 生ファイル）には、ページ遷移でトークンを付けられません。Google セッションで識別できるユーザー（オーナー / 同じドメイン）と `public` のリポジトリでしか使えません。Gmail ユーザーは Web UI のコミットビューを使ってください（`?access_token=` を付ければ表示はできますが、URL がブラウザの履歴に残ります）。
- スクリプトプロパティは GAS エディタの編集者なら誰でも読み書きできます。ACL は「Web アプリの利用者」に対する制御で、「スクリプトの編集者」は対象外です。編集者は最小限にしてください。
- push の途中で権限を外しても、すでに受け付けたリクエストは完了します。権限は、分割 push の各リクエストの先頭で確認します。

## 10. API（`google.script.run`）

すべて JSON 文字列を返し、失敗時は `{ "ok": false, "error": "..." }` です。`credential` は省略可（`null`）です。

| 関数 | 内容 |
| :--- | :--- |
| `git_list_repos(credential)` / `git_create_repo(credential, repo, description)` / `git_get_commits(credential, repo)` / `git_get_commit_detail(credential, repo, oid)` | リポジトリ API（権限で絞り込み、`viewer` に呼び出し元と権限） |
| `git_create_fork(credential, repo)` | 自分の fork（`forks/<email>/<既定ブランチ>`）を作成 |
| `git_delete_repo(credential, repo, confirmName)` | リポジトリを削除（管理者のみ。`confirmName` に同じ名前が必要） |
| `git_auth_whoami(credential)` | 呼び出し元と権限 |
| `git_auth_request_code(email)` / `git_auth_verify_code(email, code)` / `git_auth_logout(credential)` | ログインコード |
| `git_auth_list_my_tokens` / `git_auth_create_my_token(credential, label, days)` / `git_auth_revoke_my_token(credential, id)` | 自分のトークン |
| `git_admin_get_config` / `git_admin_save_user(credential, userJson, invite)` / `git_admin_delete_user` / `git_admin_save_repo_policy(credential, repo, visibility)` / `git_admin_save_settings(credential, settingsJson)` / `git_admin_issue_token(credential, email, label, days)` / `git_admin_revoke_token` | 管理画面（管理者のみ） |
| `git_admin_save_branch_protection(credential, repo, rulesJson)` / `git_admin_set_user_suspended(credential, email, suspended)` / `git_admin_revoke_user_credentials(credential, email)` | ブランチ保護 / 停止・再開 / トークンとセッションの失効（管理者のみ） |
| `git_init_repo(repo)` / `git_issue_owner_token(label)` | GAS エディタ用（Google セッションのオーナーのみ） |

`userJson` の形式（未知のキーはエラー）:

```json
{ "email": "alice@gmail.com", "role": "user", "can_create_repos": false, "disabled": false,
  "repos": { "my-project": "write", "docs": "read", "lib": "fork" }, "note": "" }
```

`rulesJson` の形式（リポジトリのルールをまとめて置き換え。未知のキーはエラー）:

```json
[ { "pattern": "main" },
  { "pattern": "release/*", "restrict_push": true, "allowed_pushers": ["alice@gmail.com"], "enforce_admins": true } ]
```

HTTP（`doGet` / `doPost`）では、資格情報をクエリパラメーター `access_token` か、POST の JSON エンベロープの `access_token` で渡します。
