//! Invites: how someone outside the trusted networks gets to share files.
//!
//! The operator makes one on the server (`yuiolink-server invite create`) and
//! sends its link. Opening the link shows a page; its button accepts the invite
//! for that browser, which gets a pass in a cookie. Two steps, so that a chat
//! app fetching the link for a preview does not use it up, as with a one-time
//! link. An invite is accepted by as many browsers as the operator said (one
//! unless told otherwise), then it is spent, and a copy of it left in a chat
//! gives nobody anything.
//!
//! Like everything here, both end by themselves: an invite nobody accepts, after
//! seven days; a pass, after the time the operator gave.
//!
//! The database holds only hashes of the two tokens (`db::insert_invite`).

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use maud::{Markup, html};

use crate::access::{MayUpload, Uploader, from_another_site};
use crate::config::Config;
use crate::db;
use crate::error::AppError;
use crate::files::human_size;
use crate::paint::Paint;
use crate::security::OWN_FORMS;
use crate::views::{self, document_short, home_chip, humanize_duration, humanize_expires_in};
use crate::web::{AppState, parse_duration};

const DAY: i64 = 86_400;
/// How long an invite waits to be accepted.
const OPEN_SECS: i64 = 7 * DAY;
/// How long a pass lasts unless the operator says.
const ACCESS_SECS: i64 = 30 * DAY;
/// Longest pass: a year, so that none is forgotten forever.
const MAX_ACCESS_SECS: i64 = 366 * DAY;

// --------------------------------------------------------------------------
// The pass cookie
// --------------------------------------------------------------------------

/// Over HTTPS the name starts with `__Host-`, which browsers accept only from
/// this very host over a secure connection: no neighbor under the same domain
/// can plant one.
fn cookie_name(state: &AppState) -> &'static str {
    if state.base_url.starts_with("https") {
        "__Host-yl_pass"
    } else {
        "yl_pass"
    }
}

/// The pass this browser holds, if any. Not yet checked.
pub fn pass_cookie<'a>(headers: &'a HeaderMap, state: &AppState) -> Option<&'a str> {
    let name = cookie_name(state);
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

fn set_pass(res: &mut Response, state: &AppState, pass: &str, seconds: i64) {
    let secure = if state.base_url.starts_with("https") {
        "; Secure"
    } else {
        ""
    };
    // Lax, not Strict: a page here reached by a link elsewhere should know the
    // person may share files. Lax still sends nothing with another site's form.
    let cookie = format!(
        "{}={pass}; Path=/; Max-Age={seconds}; HttpOnly; SameSite=Lax{secure}",
        cookie_name(state)
    );
    res.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie).expect("a pass cookie is ASCII"),
    );
}

// --------------------------------------------------------------------------
// Pages
// --------------------------------------------------------------------------

/// A number and its unit, kept on one line.
fn whole(amount: &str) -> String {
    amount.replace(' ', "\u{a0}")
}

/// The largest file `who` may share now, in words.
async fn largest(state: &AppState, who: &Uploader) -> String {
    let most = state.files.most(&state.pool, who).await.unwrap_or(0);
    whole(&human_size(most))
}

fn page(title: &str, body: Markup) -> Markup {
    document_short(
        &format!("YuioLink \u{2014} {title}"),
        html! {
            (home_chip("/", "Go to YuioLink"))
            h2.page-title { (title) }
            (body)
        },
        html! {},
    )
}

/// `GET /invite` — whether this browser may share files, why, and until when.
pub async fn status(State(state): State<AppState>, MayUpload(who): MayUpload) -> Response {
    let limit = match &who {
        Some(who) => largest(&state, who).await,
        None => String::new(),
    };
    let body = match &who {
        Some(Uploader::Invited { until, .. }) => html! {
            p.meta.block-text {
                "This browser can share files and images up to " (limit) ". "
                "That ends in " strong { (whole(&humanize_expires_in(until))) } "."
            }
            a.btn.btn-block href="/" { "Share Something" }
            form method="post" action="/invite/leave" {
                button.redo-btn type="submit" { "Stop sharing files from this browser" }
            }
        },
        Some(Uploader::Network) => html! {
            p.meta.block-text {
                "You are on a network this site trusts, so you can share files and images up to "
                (limit) "."
            }
            a.btn.btn-block href="/" { "Share Something" }
        },
        Some(Uploader::Anyone { .. }) => html! {
            p.meta.block-text {
                "Anyone can share files and images here, now up to " (limit) ". The larger one is, "
                "the shorter it can stay. An invite from whoever runs this site lifts that."
            }
            a.btn.btn-block href="/" { "Share Something" }
        },
        None => html! {
            p.meta.block-text {
                "Anyone can share links and text here. Files and images take an invite from "
                "whoever runs this site. If you have one, open its link in this browser."
            }
            a.btn.btn-block href="/" { "Share a Link or Text" }
        },
    };
    let title = if who.is_some() {
        "You Can Share Files"
    } else {
        "Sharing Files Takes an Invite"
    };
    ([OWN_FORMS], Html(page(title, body).into_string())).into_response()
}

/// `GET /invite/{token}` — what the invite gives. Accepts nothing.
pub async fn show(State(state): State<AppState>, Path(token): Path<String>) -> Response {
    let seconds = match db::open_invite(&state.pool, &token).await {
        Ok(Some(seconds)) => seconds,
        Ok(None) => return over(),
        Err(e) => return AppError::internal(e).into_response(),
    };
    let body = html! {
        p.meta.block-text {
            "Accept, and this browser can share files and images here for "
            strong { (whole(&humanize_duration(seconds))) } ", up to "
            (largest(&state, &Uploader::Network).await) " each. Every one still expires within "
            (whole(&humanize_duration(state.max_ttl_secs))) "."
        }
        form method="post" action={ "/invite/" (token) } {
            button.btn.btn-block type="submit" { "Accept Invite" }
        }
        p.meta.block-text {
            "It is kept as a cookie in this browser only, so accept it where you will use it. "
            "An invite usually works once."
        }
    };
    let page = page("You\u{2019}re Invited to Share Files", body);
    ([OWN_FORMS], Html(page.into_string())).into_response()
}

/// Spent, expired, revoked and never real all read alike: only the operator can
/// tell them apart, and does not need this page to.
fn over() -> Response {
    let body = html! {
        p.meta.block-text {
            "It was already accepted, it expired, or it was taken back. "
            "Ask whoever sent it for a new one."
        }
        a.btn.btn-block href="/" { "Go to YuioLink" }
    };
    (
        StatusCode::GONE,
        Html(page("This Invite Is Over", body).into_string()),
    )
        .into_response()
}

/// `POST /invite/{token}` — accept it for this browser.
pub async fn accept(
    State(state): State<AppState>,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> Response {
    if from_another_site(&headers, &state.base_url) {
        return refuse_other_site();
    }
    // Accepting again where a pass is already held would only spend a place.
    if let Some(held) = pass_cookie(&headers, &state)
        && matches!(db::pass(&state.pool, held).await, Ok(Some(_)))
    {
        return Redirect::to("/invite").into_response();
    }
    let pass = yuiolink_core::generate_token();
    match db::accept_invite(&state.pool, &token, &pass).await {
        Ok(Some(seconds)) => {
            let mut res = Redirect::to("/invite").into_response();
            set_pass(&mut res, &state, &pass, seconds);
            res
        }
        Ok(None) => over(),
        Err(e) => AppError::internal(e).into_response(),
    }
}

/// `POST /invite/leave` — give up this browser's pass.
pub async fn leave(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if from_another_site(&headers, &state.base_url) {
        return refuse_other_site();
    }
    if let Some(pass) = pass_cookie(&headers, &state)
        && let Err(e) = db::delete_pass(&state.pool, pass).await
    {
        return AppError::internal(e).into_response();
    }
    let mut res = Redirect::to("/invite").into_response();
    set_pass(&mut res, &state, "", 0);
    res
}

fn refuse_other_site() -> Response {
    (
        StatusCode::FORBIDDEN,
        Html(views::error_page(403, "That has to be done on YuioLink itself.").into_string()),
    )
        .into_response()
}

// --------------------------------------------------------------------------
// The command line
// --------------------------------------------------------------------------

pub const USAGE: &str = "\
usage: yuiolink-server invite create LABEL [--devices N] [--access TIME]
       yuiolink-server invite list
       yuiolink-server invite revoke ID [--files]

Invites let someone share files here from outside the trusted networks
(YUIOLINK_UPLOAD_IPS). Run these where the server runs, as its user, with the
same YUIOLINK_DB and YUIOLINK_BASE_URL.

  create LABEL     make an invite and print its link; LABEL is your name for it
    --devices N      how many browsers may accept it (1)
    --access TIME    how long each may share files, like 12h or 30d (30d)
  list             every invite: who holds one, and until when
  revoke ID        end an invite and the access it gave
    --files          and delete the files shared with it
";

/// What the command line asked for.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Create {
        label: String,
        devices: i64,
        access: i64,
    },
    List,
    Revoke {
        id: i64,
        files: bool,
    },
    Help,
}

/// Reads the words after `invite`. An option it does not know is refused, and a
/// label that starts with `-` goes after `--`, so a mistyped option never
/// becomes a label.
pub fn parse(args: &[String]) -> Result<Command, String> {
    let Some((verb, rest)) = args.split_first() else {
        return Err("Say what to do: create, list or revoke.".into());
    };
    let mut operands: Vec<&str> = Vec::new();
    let (mut devices, mut access, mut files) = (None, None, false);
    let mut words = rest.iter().map(String::as_str);
    while let Some(word) = words.next() {
        match (verb.as_str(), word) {
            (_, "-h" | "--help") => return Ok(Command::Help),
            (_, "--") => operands.extend(words.by_ref()),
            ("create", "--devices") => {
                let n = words.next().and_then(|n| n.parse().ok());
                devices = Some(
                    n.filter(|n| (1..=100).contains(n))
                        .ok_or("--devices takes a number from 1 to 100.")?,
                );
            }
            ("create", "--access") => {
                let t = words.next().and_then(parse_duration);
                access = Some(
                    t.filter(|t| (60..=MAX_ACCESS_SECS).contains(t))
                        .ok_or("--access takes a time from 1m to 366d, like 12h or 30d.")?,
                );
            }
            ("revoke", "--files") => files = true,
            (_, w) if w.starts_with('-') && w != "-" => {
                return Err(format!("There is no option {w} here."));
            }
            (_, w) => operands.push(w),
        }
    }
    match (verb.as_str(), operands.as_slice()) {
        ("-h" | "--help", _) => Ok(Command::Help),
        ("create", [label]) => {
            let label = label.trim();
            if label.is_empty() || label.chars().count() > 80 {
                return Err("A label has 1 to 80 characters.".into());
            }
            if label_hides(label) {
                return Err("A label cannot hold hidden or control characters.".into());
            }
            Ok(Command::Create {
                label: label.to_owned(),
                devices: devices.unwrap_or(1),
                access: access.unwrap_or(ACCESS_SECS),
            })
        }
        ("create", _) => Err("create takes one label; put quotes around one with spaces.".into()),
        ("list", []) => Ok(Command::List),
        ("list", _) => Err("list takes nothing after it.".into()),
        ("revoke", [id]) => match id.parse() {
            Ok(id) => Ok(Command::Revoke { id, files }),
            Err(_) => Err("revoke takes the number `invite list` shows.".into()),
        },
        ("revoke", _) => Err("revoke takes one number, as `invite list` shows it.".into()),
        (other, _) => Err(format!("There is no `invite {other}`.")),
    }
}

/// The list prints labels to a terminal, so nothing in one may act on it.
fn label_hides(label: &str) -> bool {
    label.chars().any(char::is_control) || views::hidden_counts(label, false).0 > 0
}

/// Runs one command against the server's database.
pub async fn run(command: Command, config: &Config) -> anyhow::Result<()> {
    // Opening a database makes one that is missing, which here would mean an
    // invite to nowhere.
    if !std::path::Path::new(&config.db_path).exists() {
        anyhow::bail!(
            "There is no database at {}. Set YUIOLINK_DB to the server's.",
            config.db_path
        );
    }
    let pool = db::connect(&config.db_path).await?;
    let (out, err) = (Paint::stdout(), Paint::stderr());
    match command {
        Command::Help => print!("{USAGE}"),
        Command::Create {
            label,
            devices,
            access,
        } => {
            let token = yuiolink_core::generate_token();
            let (id, accept_by) =
                db::insert_invite(&pool, &label, &token, OPEN_SECS, access, devices).await?;
            println!("{}", out.id(format!("{}invite/{token}", config.base_url)));
            // Beside the link, not in it: `| pbcopy` takes the link alone.
            eprint!("\n{}", made(id, &label, devices, access, &accept_by, err));
        }
        Command::List => {
            let invites = db::list_invites(&pool).await?;
            if invites.is_empty() {
                println!(
                    "{} No invites. `create LABEL` makes one.",
                    out.dim("\u{2205}")
                );
            } else {
                print!("{}", table(&invites, out));
            }
        }
        Command::Revoke { id, files } => match db::revoke_invite(&pool, id, files).await? {
            None => anyhow::bail!("There is no invite {id}. `list` shows them."),
            Some((label, withdrawn)) => {
                println!(
                    "{} revoked invite {}: {label}",
                    out.good("\u{2713}"),
                    out.id(id)
                );
                println!("Nobody can share files with it now.");
                match (files, withdrawn) {
                    (true, 0) => println!("It had no files left."),
                    (true, n) => println!(
                        "Withdrew {n} file{}. The server deletes {} within a minute.",
                        if n == 1 { "" } else { "s" },
                        if n == 1 { "it" } else { "them" },
                    ),
                    (false, _) => println!("Files already shared stay until they expire."),
                }
            }
        },
    }
    Ok(())
}

/// What `create` says beside the link.
fn made(id: i64, label: &str, devices: i64, access: i64, accept_by: &str, p: Paint) -> String {
    let browsers = if devices == 1 {
        "1 browser".to_owned()
    } else {
        format!("{devices} browsers")
    };
    let row = |name: &str, value: &str| format!("{}{value}\n", p.label(format!("{name:<12}")));
    [
        format!("{} made invite {}: {label}\n", p.good("\u{2713}"), p.id(id)),
        row("for:", &browsers),
        row("accept by:", &format!("{accept_by} UTC")),
        row(
            "gives:",
            &format!("{} of sharing files", humanize_duration(access)),
        ),
        format!("{}\n", p.note("The link is not shown again.")),
    ]
    .concat()
}

/// The invites, one to a row. The label comes last: it is the one thing here
/// whose length and words someone chose.
fn table(invites: &[db::Invite], p: Paint) -> String {
    const NONE: &str = "\u{2205}";
    let head = format!(
        "{:>4}  {:<13}  {:<10}  {:<10}  {:<16}  {:<18}  {:>5}  label",
        "id", "state", "accepted", "gives", "accept by (UTC)", "shares until (UTC)", "files"
    );
    let mut lines = vec![p.label(head)];
    for i in invites {
        let (mark, state) = if i.passes > 0 {
            (p.good("\u{2713}"), format!("{} sharing", i.passes))
        } else if i.open {
            ("\u{25CC}".to_owned(), "waiting".to_owned())
        } else {
            (p.dim(NONE), "over".to_owned())
        };
        // Widths go on before the color, whose bytes would count as columns.
        let when = |t: Option<&str>| match t {
            // To the minute: 2027-01-06 19:22.
            Some(t) => t.get(..16).unwrap_or(t).to_owned(),
            None => p.dim(format!("{NONE:<16}")),
        };
        lines.push(format!(
            "{}  {mark} {state:<11}  {:<10}  {:<10}  {}  {}    {:>5}  {}",
            p.id(format!("{:>4}", i.id)),
            format!("{} of {}", i.accepted, i.devices),
            humanize_duration(i.access_seconds),
            when(i.open.then_some(i.accept_by.as_str())),
            when(i.passes_until.as_deref().filter(|_| i.passes > 0)),
            i.files,
            i.label,
        ));
    }
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Result<Command, String> {
        parse(&line.split(' ').map(str::to_owned).collect::<Vec<_>>())
    }

    #[test]
    fn commands_are_read() {
        assert_eq!(
            read("create Anna"),
            Ok(Command::Create {
                label: "Anna".into(),
                devices: 1,
                access: ACCESS_SECS
            })
        );
        assert_eq!(
            read("create --devices 3 --access 12h Anna"),
            Ok(Command::Create {
                label: "Anna".into(),
                devices: 3,
                access: 43_200
            })
        );
        assert_eq!(read("list"), Ok(Command::List));
        assert_eq!(
            read("revoke 4 --files"),
            Ok(Command::Revoke { id: 4, files: true })
        );
        assert_eq!(read("create -h"), Ok(Command::Help));
    }

    #[test]
    fn a_mistake_is_refused_never_guessed() {
        for line in [
            "create",
            "create Anna Berg",
            "create --device 3 Anna",
            "create -Anna",
            "create --devices 0 Anna",
            "create --devices",
            "create --access forever Anna",
            "create --access 3650d Anna",
            "create \u{202E}annA",
            "create --files Anna",
            "list all",
            "list --files",
            "revoke Anna",
            "revoke",
            "remove 4",
        ] {
            assert!(read(line).is_err(), "{line}");
        }
        assert!(
            matches!(read("create -- -Anna"), Ok(Command::Create { label, .. }) if label == "-Anna")
        );
    }

    #[test]
    fn what_is_printed_lines_up_with_and_without_color() {
        let invite = |id, label: &str, open, passes| db::Invite {
            id,
            label: label.into(),
            accept_by: "2027-01-06 19:22:10".into(),
            access_seconds: 366 * DAY,
            devices: 3,
            accepted: passes,
            open,
            passes,
            passes_until: (passes > 0).then(|| "2027-12-31 19:30:00".into()),
            files: 2,
        };
        let rows = [
            invite(1, "Me", true, 1),
            invite(2, "Anna", true, 0),
            invite(12, "Bo", false, 0),
        ];
        let plain = table(&rows, Paint::always(false));
        assert!(!plain.contains('\u{1b}'));
        let column = |line: &str, word: &str| line[..line.rfind(word).unwrap()].chars().count();
        let lines: Vec<&str> = plain.lines().collect();
        let at = column(lines[0], "label");
        for (line, label) in lines[1..].iter().zip(["Me", "Anna", "Bo"]) {
            assert_eq!(column(line, label), at, "{plain}");
        }
        assert!(lines[1].contains("\u{2713} 1 sharing"), "{plain}");
        assert!(lines[2].contains("\u{25CC} waiting"), "{plain}");
        assert!(lines[3].contains("\u{2205} over"), "{plain}");

        // The color changes nothing but the color.
        let bare = |s: &str| {
            let mut out = String::new();
            let mut parts = s.split('\u{1b}');
            out.push_str(parts.next().unwrap());
            for part in parts {
                out.push_str(part.split_once('m').unwrap().1);
            }
            out
        };
        let colored = table(&rows, Paint::always(true));
        assert_ne!(colored, plain);
        assert_eq!(bare(&colored), plain);
        let said = |on| {
            made(
                1,
                "Me",
                3,
                366 * DAY,
                "2027-01-06 19:22:10",
                Paint::always(on),
            )
        };
        assert_eq!(bare(&said(true)), said(false));
    }
}
