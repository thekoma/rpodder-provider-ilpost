# rpodder-provider-ilpost

The podcasts of [Il Post](https://www.ilpost.it) for [rpodder](https://github.com/thekoma/rpodder), as a provider plugin. It reads Il Post's podcast API with one subscriber account, as [ilpostapi](https://github.com/thekoma/ilpostapi) does, and hands rpodder the podcasts and their episodes. rpodder then serves each podcast as an RSS feed to the users the admin allows.

The crate is both:

- a **library**, `rpodder_provider_ilpost::IlPost`, which rpodder compiles in behind its `provider-ilpost` feature (on by default);
- a **binary**, `rpodder-provider-ilpost`, which serves the same provider over stdin and stdout through the SDK's `run()`, as an external plugin.

It implements the contract of [`rpodder-provider-sdk`](https://github.com/thekoma/rpodder-provider-sdk) (contract 1).

## Settings

| Key | Kind | Required | Label |
|---|---|---|---|
| `email` | text | yes | Email |
| `password` | secret | yes | Password |

The admin sets them once in rpodder. They arrive with every call, so the plugin keeps no configuration of its own.

## Icon

`describe` declares `assets/icon.png` (64×64, from `assets/icon.svg`), which rpodder shows beside the plugin's name and after the titles of its podcasts. It is a neutral mark drawn for rpodder, not Il Post's logo: Lucide's "audio-lines" bars (ISC License, whose full notice is in the SVG) on a dark square. To redraw it, edit the SVG and render it with `rsvg-convert -w 64 -h 64 assets/icon.svg -o assets/icon.png`.

## How it talks to Il Post

- **Login**: `POST https://api-prod.ilpost.it/user/v1/auth/login` with the form `username`, `password`. The token is at `data.data.token`. It is kept for 2 hours and reused only while the email and the password equal the call's own, so a changed password logs in again at once. `check` is this login, cached or fresh.
- **Data calls** send `Apikey: testapikey` and `Token: <token>`, as ilpostapi does; the login sends neither.
  - `podcasts`: `GET /podcast/v1/podcast/`.
  - `episodes`: `GET /podcast/v1/podcast/{id}/`, every page. Episodes released before `since` are dropped (undated ones are kept), and the rest are sorted newest first, undated last.
  - `media`: pages the podcast's episodes until it finds the episode and answers its audio URL (`kind: "url"`, no expiry).
- **Paging**: `?pg={n}&hits=500` until `n × 500 >= head.data.total` or a page is empty, at most 10 pages (5000 items). Hitting the cap writes one stderr line with the podcast id (or `list`) and the counts.
- **Field mapping**: `link` is `share_url`, else (podcasts only) `url`; an episode's `guid` is `share_url`; its description is `content_html`, else `description`; titles and the author are plain text, so their HTML character references are decoded (`L&#8217;importanza` becomes `L’importanza`, `H&#038;M` becomes `H&M`), while descriptions are HTML and keep theirs; `duration` is `milliseconds / 1000`; `filesize` is `size`. `size` and `milliseconds` are read leniently: a number or a numeric string gives the value, anything else none. A date without an offset is read as `+01:00`. The audio URL's path is percent-encoded exactly as ilpostapi's `_sanitize_url`, so episodes keep the URL they had in ilpostapi's feeds.
- Each request has a 20 s timeout and the User-Agent `rpodder-provider-ilpost/<version> (+https://github.com/thekoma/rpodder-provider-ilpost)`.

### Errors

| Il Post answers | The plugin returns |
|---|---|
| 401, 403 or no token on the login | `auth`: "invalid credentials" |
| 401 or 403 on a data call | Logs in again and repeats the request once |
| …a second 401, or a second 403 on the podcast list | `auth`: "invalid credentials" |
| …a second 403 on one podcast's episodes | `bad_request`: "forbidden: &lt;podcast id&gt;", so rpodder goes on with the other podcasts |
| 429 | Waits 10 s and retries, up to 3 times, then `limited` |
| 404 on a podcast's episodes | `bad_request`: "unknown podcast" |
| Any other non-2xx | `internal`: "HTTP &lt;status&gt;" |
| A body that is not the expected JSON | `internal`: "unexpected response" |

No error text and no log line carries the email, the password, the token or a response body. The stderr lines carry podcast ids and counts only.

## Il Post's terms

The plugin logs in with one Il Post subscription, the admin's, and rpodder serves its podcasts to the users the admin allows. Whether Il Post's terms allow sharing a subscription that way is between the admin and Il Post. Allow only the people the subscription is meant for.

## Build and test

With a stable Rust toolchain:

```sh
cargo test --all-features
cargo fmt --all -- --check
cargo clippy --all-features --all-targets -- -D warnings
cargo build --release --bin rpodder-provider-ilpost
```

Without one, Docker's official image runs the tests and the build, for example `docker run --rm -v "$PWD":/src -w /src rust:bookworm cargo test --all-features`. On each `v*` tag, the release workflow builds static (musl) binaries for amd64 and arm64 and attaches them to the GitHub release.

The tests never reach Il Post: they run against a local [wiremock](https://crates.io/crates/wiremock) server, with hand-written fixtures in `tests/fixtures/` that use ilpostapi's field names and no real data.

## Manual check with the real account

Run by the owner before merge, since it needs the real account. Export `ILPOST_EMAIL` and `ILPOST_PASSWORD` in your shell first, for example from your password manager's CLI, so the values never sit in a command line or the shell history. Then:

```sh
scripts/manual-check.sh
```

The script builds the debug binary in Docker, sends `check` and `podcasts` to it, then `episodes` for the first podcast, and fetches the newest episode's audio URL with `curl -I` and no headers. `jq` reads the credentials with `env`, so they appear in no command line, and the script prints neither them nor the token.

Expected:

- `check` is `{"result":{},"error":null}`;
- `podcasts` is a non-empty count of real podcasts;
- the audio URL answers `200` with an `audio/` content type, which confirms the URLs are public.

## License

AGPL-3.0-or-later, like rpodder, which compiles this crate in. See `LICENSE`.
