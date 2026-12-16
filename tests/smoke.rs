// SPDX-License-Identifier: MIT
//! Exercise the checkout binary, optional `XPD_BIN` scanner and both MCP transports.

use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use http::Request;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::TcpStream;
use tokio::process::{Child, ChildStdout, Command as AsyncCommand};
use tokio::time::{sleep, timeout};

const FORECAST: &str = "df['lag'] = df['y'].shift(-1)\n";
const MIXED: &str = "train_test_split(X, y, shuffle = False)
wrap(train_test_split(X, y, shuffle=True))
print('KFold(shuffle=True)')
series.rolling(3, None, True)
df.fillna(value = 0)
df.drop_duplicates( )
";
const BAD: &str = "import pandas as pd
df = pd.DataFrame({'a':[1,2],'k':[1,2]})
other = df.copy()
for i,row in df.iterrows():
    df['a'][i] = row['a'] * 2
df.dropna(inplace=True)
m = pd.merge(df, other, on='k')
out = pd.DataFrame()
for f in ['x.csv']:
    out = pd.concat([out,pd.read_csv(f)])
";
const HISTORY: &str = "wd_b/length-and-history";

// Resolve relative overrides before xpo changes to the temporary project directory.
fn xpd_bin() -> Option<PathBuf> {
    env::var_os("XPD_BIN").map(|path| std::path::absolute(path).expect("absolute XPD_BIN"))
}

struct Project(TempDir);

impl Project {
    fn new() -> Self {
        Self(tempdir().expect("create project"))
    }

    fn root(&self) -> &Path {
        self.0.path()
    }

    fn write(&self, name: &str, contents: impl AsRef<[u8]>) {
        fs::write(self.root().join(name), contents).expect("write fixture");
    }

    fn panel(&self) {
        self.write(
            "panel.py",
            "model.fit(train, static_features=[])\nmodel.predict(h=7)\n",
        );
        self.write(
            "series.json",
            json!({
                "series": [{"unique_id": "wd_b", "unsupported_periods": [365.0]}],
                "varying_columns": ["weather"]
            })
            .to_string(),
        );
    }

    fn xpo(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_xpo"));
        cmd.current_dir(self.root())
            .args(args)
            .env("UV_OFFLINE", "1");
        if let Some(scanner) = xpd_bin() {
            cmd.env("XPD_BIN", scanner);
        }
        for (key, _) in env::vars_os() {
            if key.as_encoded_bytes().starts_with(b"GIT_")
                || key.as_encoded_bytes().starts_with(b"XPO_MCP_")
            {
                cmd.env_remove(key);
            }
        }
        cmd
    }

    fn workflow(&self, args: &[&str]) -> Command {
        let mut cmd = self.xpo(&["workflow"]);
        cmd.args(args).args(["--db", "ledger.sqlite"]);
        cmd
    }

    fn audit(&self, path: &str) -> Command {
        self.xpo(&["audit", path, "--db", "ledger.sqlite"])
    }

    // Expose a PATH scanner but no uvx so the fallback check stays offline.
    fn xpd_only(&self, target: &Path) -> OsString {
        let dir = self.root().join("xpd-only");
        fs::create_dir(&dir).expect("create launcher directory");
        std::os::unix::fs::symlink(target, dir.join("xpd")).expect("link launcher");
        let path = env::var_os("PATH").expect("PATH");
        let kept = env::split_paths(&path)
            .filter(|p| p.is_absolute() && !p.join("uvx").is_file() && !p.join("xpd").is_file());
        let search = env::join_paths(std::iter::once(dir).chain(kept)).expect("launcher PATH");
        for tool in ["uvx", "xpd"] {
            assert_eq!(
                env::split_paths(&search).any(|p| p.join(tool).is_file()),
                tool == "xpd",
                "{tool} in {search:?}"
            );
        }
        search
    }
}

#[track_caller]
fn output(cmd: &mut Command) -> String {
    let result = cmd.output().expect("launch command");
    assert!(result.status.success(), "{cmd:?}: {result:?}");
    String::from_utf8(result.stdout).expect("UTF-8 stdout")
}

fn which(name: &str) -> PathBuf {
    output(Command::new("which").arg(name)).trim().into()
}

#[track_caller]
fn report(cmd: &mut Command) -> Value {
    let stdout = output(cmd.args(["--format", "json"]));
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{cmd:?}: {e}: {stdout}"))
}

#[track_caller]
fn list(value: &Value) -> &[Value] {
    value
        .as_array()
        .unwrap_or_else(|| panic!("expected array, got {value}"))
}

#[track_caller]
fn string(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("expected string, got {value}"))
}

fn words(command: &Value) -> Vec<String> {
    shlex::split(string(command)).expect("shell quoting")
}

#[test]
fn cli_catalog_sidecar_and_forced_color() {
    let p = Project::new();
    let catalog = report(&mut p.xpo(&["catalog"])).to_string();
    assert!(!catalog.to_lowercase().contains("skill"), "{catalog}");
    let data_prep = report(&mut p.xpo(&["catalog", "data-prep"]));
    assert!(
        list(&data_prep["questions"])
            .iter()
            .any(|q| q["id"] == "rewrite-equivalence" && string(&q["text"]).contains("xpd equiv")),
        "{data_prep}"
    );
    output(&mut p.xpo(&["sidecar"]));
    let styled = output(
        p.xpo(&["commands", "--format", "text"])
            .env("NO_COLOR", "")
            .env("CLICOLOR_FORCE", "1"),
    );
    let first = styled.lines().next().expect("command line");
    assert!(
        first.contains("\x1b[") && first.contains("\x1b[0m"),
        "{first:?}"
    );
}

fn assert_history_required(state: &Value) {
    assert!(
        list(&state["open_questions"])
            .iter()
            .any(|q| q["id"] == HISTORY && q["requires_na"] == true),
        "{state}"
    );
}

#[test]
fn measured_history_requires_na() {
    let p = Project::new();
    p.panel();
    let state = report(&mut p.workflow(&[
        "start",
        "time-series",
        "panel.py",
        "--series-facts",
        "series.json",
    ]));
    let id = string(&state["run_id"]);
    assert_history_required(&state);
    assert!(
        list(&state["open_questions"])
            .iter()
            .any(|q| string(&q["prompt"]).contains("weather")),
        "{state}"
    );
    for args in [
        &["answer", id, HISTORY, "pass"][..],
        &["answer", id, HISTORY, "accepted"],
        &["finish", id],
    ] {
        let result = p
            .workflow(args)
            .args(["--format", "json"])
            .output()
            .expect("workflow");
        assert!(
            !result.status.success()
                && String::from_utf8_lossy(&result.stderr).contains("requires na"),
            "{args:?}: {result:?}"
        );
    }
    report(&mut p.workflow(&["answer", id, HISTORY, "na"]));
}

fn assert_leakage(survey: &Value) {
    assert!(
        list(&survey["findings"])
            .iter()
            .any(|f| f["kind"] == "future-shift-leakage"),
        "{survey}"
    );
}

#[test]
fn provider_survey_answer_and_force_finish() {
    let p = Project::new();
    p.write("forecast.py", FORECAST);
    let provider = report(&mut p.xpo(&["provider", "check", "--db", "ledger.sqlite"]));
    assert_eq!(provider["ok"], true, "{provider}");
    assert_leakage(&report(&mut p.xpo(&[
        "workflow",
        "survey",
        "time-series",
        "forecast.py",
    ])));
    let started = report(&mut p.workflow(&["start", "time-series", "forecast.py"]));
    let id = string(&started["run_id"]);
    let question = string(&started["open_questions"][0]["id"]);
    let answered = report(&mut p.workflow(&["answer", id, question, "verified in smoke"]));
    assert!(answered["answers"].get(question).is_some(), "{answered}");
    let finished = report(&mut p.workflow(&["finish", id, "--force"]));
    assert_eq!(finished["status"], "finished", "{finished}");
}

fn lines<'a>(audit: &'a Value, kind: &str) -> Vec<&'a str> {
    list(&audit["workflows"])
        .iter()
        .flat_map(|w| list(&w["findings"]))
        .filter(|f| f["kind"] == kind)
        .map(|f| string(&f["location"]).rsplit(':').next().expect("line"))
        .collect()
}

#[test]
fn audit_tracks_skips_line_numbers_and_split_context() {
    if xpd_bin().is_none() {
        return; // skipped: set XPD_BIN to run scanner checks
    }
    let p = Project::new();
    fs::create_dir(p.root().join("inputs")).expect("create inputs");
    p.write("inputs/two words.py", MIXED);
    p.write("inputs/invalid.py", [255]);
    let mixed = report(&mut p.audit("inputs"));
    let coverage = &mixed["coverage"];
    assert_eq!(coverage["attempted"], 2, "{mixed}");
    assert_eq!(coverage["processed"], 1, "{mixed}");
    assert_eq!(list(&coverage["skipped"]).len(), 1, "{mixed}");
    assert_eq!(mixed["clean"], false, "{mixed}");
    assert_eq!(mixed["next"]["tool"], "audit_project", "{mixed}");
    for workflow in list(&mixed["workflows"]) {
        assert_eq!(workflow["files_scanned"], 1, "{workflow}");
    }
    let missing = report(&mut p.audit("missing.py"));
    assert!(
        !list(&missing["coverage"]["skipped"]).is_empty(),
        "{missing}"
    );
    assert!(
        !p.root().join("ledger.sqlite").exists(),
        "audit created a ledger"
    );
    assert_eq!(lines(&mixed, "random-temporal-split"), ["2"], "{mixed}");
    for (kind, line) in [
        ("centered-rolling-leakage", "4"),
        ("sentinel-or-zero-imputation", "5"),
        ("unscoped-drop-duplicates", "6"),
    ] {
        assert!(lines(&mixed, kind).contains(&line), "{kind}: {mixed}");
    }
    p.write(
        "splits.py",
        "def group(X,y):
    train_test_split(X,y,random_state=1)
    cross_val_score(m,X,y,cv=GroupKFold(3))
    cross_val_score(m,Z,y,cv=GroupKFold(3))
def time(X,y):
    cv=TimeSeriesSplit()
    train_test_split(X,y,random_state=1)
    cross_val_score(m,X,y,cv=cv)
    cv.split(X,y)
def other(X,y):
    train_test_split(X,y,shuffle=False)
    cross_val_score(m,X,y,cv=TimeSeriesSplit())
",
    );
    let splits = report(&mut p.audit("splits.py"));
    assert_eq!(
        lines(&splits, "split-mismatch"),
        ["3", "8", "9"],
        "{splits}"
    );
}

#[test]
fn scanner_rejects_bad_output_and_never_falls_back_to_path_xpd() {
    let p = Project::new();
    let source = "two words.py";
    p.write(source, MIXED);
    for scanner in [
        p.root().join("absent"),
        "echo".into(),
        "true".into(),
        which("echo"),
        which("true"),
    ] {
        let failed = report(p.audit(source).env("XPD_BIN", &scanner));
        assert_eq!(failed["xpd_check"]["ok"], false, "{scanner:?}: {failed}");
        assert!(
            !string(&failed["xpd_check"]["error"]).is_empty(),
            "{scanner:?}: {failed}"
        );
        assert_eq!(failed["clean"], false, "{scanner:?}: {failed}");
    }
    let Some(scanner) = xpd_bin() else {
        return; // skipped: set XPD_BIN to test PATH fallback and explicit selection
    };
    let stale = p.xpd_only(&scanner);
    let audit = report(p.audit(source).env("PATH", &stale).env_remove("XPD_BIN"));
    assert_eq!(audit["xpd_check"]["ok"], false, "{audit}");
    assert!(
        string(&audit["xpd_check"]["error"]).contains("uvx"),
        "{audit}"
    );
    assert_eq!(audit["clean"], false, "{audit}");
    assert_eq!(audit["coverage"]["processed"], 1, "{audit}");
    assert!(
        list(&audit["workflows"])
            .iter()
            .any(|w| !list(&w["findings"]).is_empty()),
        "{audit}"
    );
    let bare = report(p.audit(source).env("PATH", &stale).env("XPD_BIN", "xpd"));
    assert_eq!(bare["xpd_check"]["ok"], false, "{bare}");
    let chosen = &report(p.audit(source).env("PATH", &stale))["xpd_check"];
    assert_eq!(chosen["ok"], true, "{chosen}");
    assert_eq!(chosen["binary"], scanner.display().to_string(), "{chosen}");
    assert_eq!(chosen["binary_args"], json!([]), "{chosen}");
}

fn assert_scanner_check(audit: &Value, scanner: &Path) {
    let check = &audit["xpd_check"];
    assert_eq!(check["ok"], true, "{check}");
    assert_eq!(check["findings_count"], 5, "{check}");
    assert_eq!(check["binary"], scanner.display().to_string(), "{check}");
    assert_eq!(check["binary_args"], json!([]), "{check}");
    assert_eq!(audit["next"]["tool"], "check", "{audit}");
}

#[test]
fn audit_parses_published_issues_and_resumes_the_ledger() {
    let Some(scanner) = xpd_bin() else {
        return; // skipped: set XPD_BIN to run scanner checks
    };
    let p = Project::new();
    p.write("bad.py", BAD);
    let bad = report(&mut p.audit("bad.py"));
    assert_scanner_check(&bad, &scanner);
    assert_eq!(bad["clean"], false, "{bad}");
    assert_eq!(list(&bad["xpd_check"]["issues"]).len(), 5, "{bad}");

    p.write("plain.py", "value = 1\n");
    let audit = || report(&mut p.audit("plain.py"));
    let plain = audit();
    assert_eq!(plain["clean"], true, "{plain}");
    assert_eq!(plain.get("next"), Some(&Value::Null), "{plain}");
    let active = report(&mut p.workflow(&["start", "data-prep", "plain.py"]));
    let id = string(&active["run_id"]);
    let step = &audit()["next"];
    assert_eq!(step["tool"], "workflow_answer", "{step}");
    assert_eq!(step["arguments"]["run_id"], id, "{step}");
    for question in list(&active["open_questions"]) {
        report(&mut p.workflow(&["answer", id, string(&question["id"]), "verified on fixture"]));
    }
    assert_eq!(audit()["next"]["tool"], "workflow_finish", "answered run");
    report(&mut p.workflow(&["finish", id]));
    assert_eq!(audit().get("next"), Some(&Value::Null), "finished run");
}

const PREP: &str = "import pandas as pd


def load(path):
    return pd.read_csv(path)


def read_orders(path):
    orders = load(path)
    orders.dropna(inplace=True)
    return orders.fillna(0)
";

fn kinds(report: &Value) -> BTreeSet<&str> {
    list(&report["findings"])
        .iter()
        .map(|f| string(&f["kind"]))
        .collect()
}

// A uv venv whose only distribution is pandas 3.0.0, read back by `uv pip list`.
fn venv_with_pandas(p: &Project) {
    output(Command::new("uv").current_dir(p.root()).args([
        "venv",
        "--offline",
        "--quiet",
        ".venv",
    ]));
    let lib = p.root().join(".venv/lib");
    let python = fs::read_dir(&lib)
        .expect("venv lib")
        .map(|e| e.expect("venv entry").path())
        .find(|d| d.join("site-packages").is_dir())
        .expect("site-packages");
    let dist = python.join("site-packages/pandas-3.0.0.dist-info");
    fs::create_dir(&dist).expect("dist-info");
    fs::write(
        dist.join("METADATA"),
        "Metadata-Version: 2.1\nName: pandas\nVersion: 3.0.0\n",
    )
    .expect("METADATA");
    fs::write(dist.join("RECORD"), "").expect("RECORD");
}

#[test]
fn data_prep_merges_xpd_data_rules_and_lists_packages() {
    if xpd_bin().is_none() {
        return; // skipped: set XPD_BIN to run scanner checks
    }
    let p = Project::new();
    p.write("prep.py", PREP);
    venv_with_pandas(&p);
    let published = report(&mut p.audit("prep.py"));
    let rules: BTreeSet<&str> = list(&published["xpd_check"]["issues"])
        .iter()
        .map(|i| string(&i["rule"]))
        .collect();
    assert!(rules.contains("generic-verb-name"), "{published}");
    for survey in [
        report(&mut p.xpo(&["workflow", "survey", "data-prep", "prep.py"])),
        report(&mut p.workflow(&["start", "data-prep", "prep.py"])),
    ] {
        let found = kinds(&survey);
        assert!(found.contains("no-inplace"), "{survey}");
        assert!(found.contains("sentinel-or-zero-imputation"), "{survey}");
        assert!(!found.contains("generic-verb-name"), "{survey}");
        let inplace = list(&survey["findings"])
            .iter()
            .find(|f| f["kind"] == "no-inplace")
            .expect("no-inplace");
        assert_eq!(inplace["severity"], "warning", "{inplace}");
        assert_eq!(inplace["location"], "prep.py:10", "{inplace}");
        assert!(
            string(&inplace["fix"]).contains("--rule pandas/no-inplace"),
            "{inplace}"
        );
        let packages = &survey["packages"];
        assert_eq!(
            Path::new(string(&packages["venv"])),
            p.root().canonicalize().expect("project root").join(".venv"),
            "{packages}"
        );
        assert_eq!(
            packages["installed"],
            json!([{"package":"pandas","import":"pandas","version":"3.0.0",
                    "purpose":"tabular data preparation and time-index operations"}]),
            "{packages}"
        );
        assert!(
            list(&packages["missing"])
                .iter()
                .any(|m| m["package"] == "skrub"),
            "{packages}"
        );
        assert!(packages.get("error").is_none(), "{packages}");
    }
    let refused = report(
        p.xpo(&["workflow", "survey", "data-prep", "prep.py"])
            .env("XPD_BIN", p.root().join("absent")),
    );
    assert!(
        list(&refused["coverage"]["skipped"])
            .iter()
            .any(|s| string(s).starts_with("xpd check: ")),
        "{refused}"
    );
}

// `margin()` reads total_cost before `costs()` adds it, and `freight()` joins total_cost again.
const WRONG_ORDER: &str = "import pandas as pd


def margin(orders: pd.DataFrame) -> pd.DataFrame:
    new = pd.DataFrame(index=orders.index).assign(
        margin=orders[\"revenue\"] - orders[\"total_cost\"],
    )
    return orders.join(new)


def costs(orders: pd.DataFrame) -> pd.DataFrame:
    new = pd.DataFrame(index=orders.index).assign(
        total_cost=orders[\"unit_cost\"] * orders[\"quantity\"],
    )
    return orders.join(new)


def freight(orders: pd.DataFrame) -> pd.DataFrame:
    new = pd.DataFrame(index=orders.index).assign(
        total_cost=orders[\"unit_cost\"] * orders[\"quantity\"] + orders[\"shipping\"],
    )
    return orders.join(new)


def report(orders: pd.DataFrame) -> pd.DataFrame:
    orders = margin(orders)
    orders = costs(orders)
    orders = freight(orders)
    return orders
";

#[test]
fn data_prep_reads_the_step_graph_and_flags_wrong_step_order() {
    if xpd_bin().is_none() {
        return; // skipped: set XPD_BIN to read the step graph
    }
    let p = Project::new();
    p.write("orders.py", WRONG_ORDER);
    for survey in [
        report(&mut p.xpo(&["workflow", "survey", "data-prep", "orders.py"])),
        report(&mut p.workflow(&["start", "data-prep", "orders.py"])),
    ] {
        let pipelines = list(&survey["read"]["graph"]["pipelines"]);
        assert_eq!(pipelines.len(), 1, "{survey}");
        let pipeline = &pipelines[0];
        assert_eq!(pipeline["name"], "report", "{pipeline}");
        let steps: Vec<(&str, &Value, &Value)> = list(&pipeline["steps"])
            .iter()
            .map(|s| (string(&s["name"]), &s["reads"], &s["columns"]))
            .collect();
        assert_eq!(
            steps,
            [
                (
                    "margin",
                    &json!(["revenue", "total_cost"]),
                    &json!(["margin"])
                ),
                (
                    "costs",
                    &json!(["quantity", "unit_cost"]),
                    &json!(["total_cost"])
                ),
                (
                    "freight",
                    &json!(["quantity", "shipping", "unit_cost"]),
                    &json!(["total_cost"])
                ),
            ],
            "{pipeline}"
        );
        assert_eq!(
            pipeline["source"],
            json!(["quantity", "revenue", "shipping", "unit_cost"]),
            "{pipeline}"
        );
        assert_eq!(pipeline["source_complete"], true, "{pipeline}");
        let order: Vec<(&str, &str, &str)> = list(&survey["findings"])
            .iter()
            .filter(|f| string(&f["kind"]).starts_with("step-"))
            .map(|f| {
                (
                    string(&f["kind"]),
                    string(&f["severity"]),
                    string(&f["location"]),
                )
            })
            .collect();
        assert_eq!(
            order,
            [
                ("step-reads-later-column", "blocking", "orders.py:4"),
                ("step-joins-existing-column", "blocking", "orders.py:20"),
            ],
            "{survey}"
        );
    }
}

#[test]
fn quest_deduplicates_paths_and_routes_published_tools() {
    let p = Project::new();
    for (paths, expected) in [
        (&[][..], &[][..]),
        (&["a plot.ts"], &["a plot.ts"]),
        (&["a plot.ts", "b.ts"], &["a plot.ts", "b.ts"]),
        (&["a plot.ts", "b.ts", "b.ts"], &["a plot.ts", "b.ts"]),
    ] {
        let mut cmd = p.xpo(&["quest", "review chart"]);
        for path in paths {
            cmd.args(["--paths", path]);
        }
        let plan = report(&mut cmd);
        let steps = list(&plan["steps"]);
        assert_eq!(steps.len(), expected.len(), "{plan}");
        for (step, &path) in steps.iter().zip(expected) {
            assert_eq!(step["mcp_tool"], "look_inspect", "{step}");
            let args = words(&step["command"]);
            assert_eq!(args[..4], ["uvx", "xpv@latest", "look", path], "{step}");
            assert_eq!(step["mcp_arguments"]["target"], path, "{step}");
            if paths.len() == 1 {
                assert_eq!(step["mcp_arguments"]["static_only"], true, "{step}");
                assert!(args.iter().any(|a| a == "--static-only"), "{step}");
            }
        }
    }
    let plan = report(&mut p.xpo(&[
        "quest",
        "forecast demand and review chart",
        "--paths",
        "chart.py",
    ]));
    let mut tools = BTreeSet::new();
    for step in list(&plan["steps"]) {
        let tool = string(&step["tool"]);
        tools.insert(tool);
        let args = words(&step["command"]);
        assert_eq!(args[..2], ["uvx", &format!("{tool}@latest")], "{step}");
    }
    assert_eq!(tools, BTreeSet::from(["xpd", "xpo", "xpv"]), "{plan}");
}

const VERSION: &str = "2026-07-28";
const FIVE_SECONDS: Duration = Duration::from_secs(5);

fn request(id: u32, method: &str, mut params: Value) -> Value {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": VERSION,
        "io.modelcontextprotocol/clientInfo": {"name": "xpo-smoke", "version": "1.0"},
        "io.modelcontextprotocol/clientCapabilities": {
            "elicitation": {"form": {}},
            "extensions": {"io.modelcontextprotocol/tasks": {}}
        }
    });
    json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params})
}

struct Mcp {
    child: Child,
    lines: Lines<BufReader<ChildStdout>>,
    id: u32,
}

impl Mcp {
    fn start(p: &Project) -> Self {
        let cmd = p.xpo(&["mcp", "--root", "."]);
        let mut child = AsyncCommand::from(cmd)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start MCP");
        let lines = BufReader::new(child.stdout.take().expect("stdout")).lines();
        Self {
            child,
            lines,
            id: 0,
        }
    }

    async fn send(&mut self, message: &Value) {
        let stdin = self.child.stdin.as_mut().expect("stdin");
        stdin
            .write_all(format!("{message}\n").as_bytes())
            .await
            .expect("write MCP");
        stdin.flush().await.expect("flush MCP");
    }

    async fn read(&mut self) -> Value {
        let line = self
            .lines
            .next_line()
            .await
            .expect("read MCP")
            .expect("unexpected MCP EOF");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"))
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let req = request(self.id, method, params);
        self.send(&req).await;
        timeout(Duration::from_secs(30), async {
            loop {
                let message = self.read().await;
                if message["id"] == self.id {
                    return message;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no response to {req}"))
    }

    async fn result(&mut self, method: &str, params: Value) -> Value {
        let mut msg = self.rpc(method, params).await;
        assert!(msg.get("result").is_some(), "{method}: {msg}");
        msg["result"].take()
    }

    async fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.result("tools/call", json!({"name": name, "arguments": arguments}))
            .await
    }

    async fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let mut result = self.call(name, arguments).await;
        assert!(
            result["isError"] != true && result["structuredContent"].is_object(),
            "{name}: {result}"
        );
        result["structuredContent"].take()
    }

    async fn close(mut self) {
        drop(self.child.stdin.take());
        let status = timeout(FIVE_SECONDS, self.child.wait())
            .await
            .expect("MCP shutdown timeout")
            .expect("wait for MCP");
        assert!(status.success(), "MCP exited with {status}");
    }
}

fn assert_cli_parity(p: &Project, names: &BTreeSet<&str>) {
    let manifest = report(&mut p.xpo(&["commands"]));
    let cli_only = ["commands", "mcp", "help"];
    for entry in list(&manifest["commands"]) {
        let name = string(&entry["name"]);
        assert_eq!(
            words(&entry["example"])[..3],
            ["uvx", "xpo@latest", name],
            "{entry}"
        );
        let tool = match name {
            _ if cli_only.contains(&name) => continue,
            "audit" => "audit_project",
            "quest" => "quest_plan",
            "catalog" => "workflow_catalog",
            "sidecar" => "sidecar",
            "workflow" | "provider" => {
                let help = output(&mut p.xpo(&[name, "--help"]));
                let (_, section) = help.split_once("Commands:").expect("subcommand help");
                let section = section.split("\n\n").next().expect("command section");
                for sub in section
                    .lines()
                    .filter_map(|line| line.split_whitespace().next())
                {
                    if !cli_only.contains(&sub) {
                        let required = format!("{name}_{sub}");
                        assert!(names.contains(required.as_str()), "missing tool {required}");
                    }
                }
                continue;
            }
            _ => panic!("CLI command {name} has no MCP mapping"),
        };
        assert!(names.contains(tool), "missing tool {tool}");
    }
}

#[tokio::test]
async fn mcp_discovery_tool_schemas_and_cli_parity() {
    let p = Project::new();
    let mut mcp = Mcp::start(&p);
    let discovery = mcp.result("server/discover", json!({})).await;
    assert!(
        list(&discovery["supportedVersions"]).contains(&json!(VERSION)),
        "{discovery}"
    );
    let extensions = &discovery["capabilities"]["extensions"];
    assert!(
        extensions.get("io.modelcontextprotocol/tasks").is_some(),
        "{extensions}"
    );
    assert!(
        extensions.get("io.modelcontextprotocol/skills").is_none(),
        "{extensions}"
    );
    let instructions = discovery.get("instructions").map_or("", string);
    assert!(
        !instructions.contains("skill://") && !instructions.contains("SKILL.md"),
        "{instructions}"
    );

    let listing = mcp.result("tools/list", json!({})).await;
    assert_eq!(listing["ttlMs"], 3_600_000, "{listing}");
    assert_eq!(listing["cacheScope"], "public", "{listing}");
    let tools = list(&listing["tools"]);
    let names = tools.iter().map(|t| string(&t["name"])).collect();
    assert_cli_parity(&p, &names);
    assert_eq!(
        names,
        BTreeSet::from([
            "workflow_survey",
            "audit_project",
            "quest_plan",
            "workflow_catalog",
            "workflow_start",
            "workflow_status",
            "workflow_answer",
            "workflow_finish",
            "provider_check",
            "sidecar"
        ]),
        "advertised tools"
    );
    for tool in tools {
        assert!(tool.get("outputSchema").is_some(), "{tool}");
        let schema = &tool["inputSchema"];
        assert_eq!(schema["type"], "object", "{tool}");
        assert!(schema.get("title").is_none(), "{tool}");
        if matches!(string(&tool["name"]), "workflow_survey" | "workflow_start") {
            let required = list(&schema["required"]);
            assert!(
                required.contains(&json!("workflow")) && !required.contains(&json!("paths")),
                "{tool}"
            );
            let properties = &schema["properties"];
            assert!(
                string(&properties["paths"]["description"]).contains("Python files"),
                "{tool}"
            );
            let facts = string(&properties["series_facts"]["description"]);
            assert!(
                facts.contains("series_facts.py") && !facts.contains("Python files"),
                "{tool}"
            );
        }
    }
    for method in [
        "tools/list",
        "resources/list",
        "resources/templates/list",
        "prompts/list",
    ] {
        let bad = mcp.rpc(method, json!({"cursor":"unexpected-cursor"})).await;
        assert_eq!(bad["error"]["code"], -32602, "{method}: {bad}");
    }
    mcp.close().await;
}

#[tokio::test]
async fn mcp_survey_defaults_evidence_and_root_confinement() {
    let p = Project::new();
    p.write("forecast.py", FORECAST);
    p.panel();
    let mut mcp = Mcp::start(&p);
    let default = mcp
        .tool("workflow_survey", json!({"workflow":"time-series"}))
        .await;
    assert_eq!(default["workflow"], "time-series", "{default}");
    let survey = mcp
        .tool(
            "workflow_survey",
            json!({"workflow":"time-series","paths":["forecast.py"]}),
        )
        .await;
    assert_leakage(&survey);
    let measured = mcp
        .tool(
            "workflow_survey",
            json!({"workflow":"time-series","paths":["panel.py"],"series_facts":"series.json"}),
        )
        .await;
    assert_history_required(&measured);
    let escape = mcp
        .call(
            "workflow_survey",
            json!({"workflow":"time-series","paths":["../escape.py"]}),
        )
        .await;
    assert_eq!(escape["isError"], true, "{escape}");
    mcp.close().await;
}

async fn finish_elicited_workflow(mcp: &mut Mcp) {
    let started = mcp
        .tool(
            "workflow_start",
            json!({"workflow":"time-series","paths":["forecast.py"],"db":"mcp.sqlite"}),
        )
        .await;
    let id = string(&started["run_id"]);
    let question = string(&started["open_questions"][0]["id"]);
    let args = json!({"run_id":id,"question_id":question,"db":"mcp.sqlite"});
    let elicit = mcp.call("workflow_answer", args.clone()).await;
    assert_eq!(elicit["resultType"], "input_required", "{elicit}");
    let key = elicit["inputRequests"]
        .as_object()
        .expect("requests")
        .keys()
        .next()
        .expect("request key");
    let answered = mcp.result("tools/call", json!({
        "name":"workflow_answer", "arguments": args,
        "inputResponses": { (key): {"action":"accept","content":{"reason":"verified via MRTR elicitation"}}}
    })).await;
    assert!(
        answered["structuredContent"]["answers"]
            .get(question)
            .is_some(),
        "{answered}"
    );
    let status = mcp
        .tool("workflow_status", json!({"db":"mcp.sqlite"}))
        .await;
    assert!(
        list(&status["runs"]).iter().any(|r| r["run_id"] == id),
        "{status}"
    );
    let finished = mcp
        .tool(
            "workflow_finish",
            json!({"run_id":id,"force":true,"db":"mcp.sqlite"}),
        )
        .await;
    assert_eq!(finished["status"], "finished", "{finished}");
    let provider = mcp.tool("provider_check", json!({"db":"mcp.sqlite"})).await;
    assert_eq!(provider["ok"], true, "{provider}");
}

#[tokio::test]
async fn mcp_background_and_direct_audits_match_after_workflow_finish() {
    let Some(scanner) = xpd_bin() else {
        return; // skipped: set XPD_BIN to run scanner checks
    };
    let p = Project::new();
    p.write("forecast.py", FORECAST);
    p.write("bad.py", BAD);
    let mut mcp = Mcp::start(&p);
    finish_elicited_workflow(&mut mcp).await;
    let task = mcp
        .call(
            "audit_project",
            json!({"paths":["forecast.py"],"db":"mcp.sqlite","background":true}),
        )
        .await;
    assert_eq!(task["resultType"], "task", "{task}");
    let id = task.get("taskId").unwrap_or(&task["task"]["taskId"]);
    let mut response = Value::Null;
    for _ in 0..50 {
        response = mcp.result("tasks/get", json!({"taskId":id})).await;
        let state = response.get("task").unwrap_or(&response);
        if matches!(
            string(&state["status"]),
            "completed" | "failed" | "cancelled"
        ) {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    let state = response.get("task").unwrap_or(&response);
    assert_eq!(state["status"], "completed", "{state}");
    let direct = mcp
        .tool(
            "audit_project",
            json!({"paths":["forecast.py"],"db":"mcp.sqlite"}),
        )
        .await;
    assert_eq!(
        state["result"]["structuredContent"], direct,
        "background vs direct"
    );
    assert!(
        direct["next"].as_object().is_some_and(|o| !o.is_empty()),
        "{direct}"
    );
    assert_eq!(direct["clean"], false, "{direct}");
    let audit = mcp
        .tool(
            "audit_project",
            json!({"paths":["bad.py"],"db":"mcp.sqlite"}),
        )
        .await;
    assert_scanner_check(&audit, &scanner);
    mcp.close().await;
}

#[tokio::test]
async fn mcp_quest_routes_to_audit_and_look() {
    let p = Project::new();
    p.write("forecast.py", FORECAST);
    let mut mcp = Mcp::start(&p);
    let plan = mcp
        .tool(
            "quest_plan",
            json!({"goal":"forecast demand and review chart","paths":["forecast.py"]}),
        )
        .await;
    for (server, tool) in [("xpd", "audit"), ("xpv", "look_inspect")] {
        assert!(
            list(&plan["steps"])
                .iter()
                .any(|s| s["mcp_server"] == server && s["mcp_tool"] == tool),
            "{plan}"
        );
    }
    mcp.close().await;
}

#[tokio::test]
async fn mcp_resources_prompts_completion_and_sidecar() {
    let p = Project::new();
    let mut mcp = Mcp::start(&p);
    let resources = mcp.result("resources/list", json!({})).await;
    let entries = list(&resources["resources"]);
    assert!(
        entries.iter().any(|r| r["uri"] == "xpo://workflows"),
        "{resources}"
    );
    assert!(
        entries
            .iter()
            .all(|r| !string(&r["uri"]).starts_with("skill://")),
        "{resources}"
    );
    let playbook = mcp
        .result("resources/read", json!({"uri":"xpo://playbooks/modeling"}))
        .await;
    assert!(
        string(&playbook["contents"][0]["text"]).chars().count() > 100,
        "{playbook}"
    );
    let prompts = mcp.result("prompts/list", json!({})).await;
    assert!(list(&prompts["prompts"]).len() >= 4, "{prompts}");
    let prompt = mcp
        .result(
            "prompts/get",
            json!({"name":"run_workflow","arguments":{"workflow":"time-series"}}),
        )
        .await;
    assert!(
        string(&prompt["messages"][0]["content"]["text"]).contains("time-series"),
        "{prompt}"
    );
    let sidecar = mcp.tool("sidecar", json!({})).await;
    let file = p.root().join(".xpd/indexes/xpo.json");
    assert_eq!(
        sidecar["output"],
        json!(file.canonicalize().expect("sidecar path")),
        "{sidecar}"
    );
    let disk: Value =
        serde_json::from_slice(&fs::read(file).expect("sidecar")).expect("sidecar JSON");
    let count = list(&disk["entries"]).len();
    assert!(count >= 1, "{sidecar}");
    assert_eq!(sidecar["entries"], count, "{sidecar}");
    let escape = mcp.call("sidecar", json!({"out":"../escape.json"})).await;
    assert_eq!(escape["isError"], true, "{escape}");
    let completion = mcp
        .result(
            "completion/complete",
            json!({
                "ref":{"type":"ref/prompt","name":"run_workflow"},
                "argument":{"name":"workflow","value":"time"}
            }),
        )
        .await;
    assert!(
        list(&completion["completion"]["values"]).contains(&json!("time-series")),
        "{completion}"
    );
    mcp.close().await;
}

#[tokio::test]
async fn mcp_legacy_initialize_and_list() {
    let p = Project::new();
    let mut mcp = Mcp::start(&p);
    mcp.send(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"legacy","version":"1.0"}
    }})).await;
    mcp.send(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await;
    mcp.send(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}))
        .await;
    let init = timeout(FIVE_SECONDS, mcp.read())
        .await
        .expect("legacy initialize");
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25", "{init}");
    let listing = timeout(FIVE_SECONDS, mcp.read())
        .await
        .expect("legacy tools/list");
    assert_eq!(list(&listing["result"]["tools"]).len(), 10, "{listing}");
    mcp.close().await;
}

fn http_server(p: &Project, host: &str) -> AsyncCommand {
    let mut cmd = AsyncCommand::from(p.xpo(&[
        "mcp",
        "--root",
        ".",
        "--transport",
        "http",
        "--host",
        host,
        "--port",
        "0",
    ]));
    cmd.kill_on_drop(true).stderr(Stdio::piped());
    cmd
}

#[tokio::test]
async fn http_refuses_non_loopback_bind_or_allowed_host_without_token() {
    let p = Project::new();
    for (host, allowed) in [
        ("198.51.100.1", None),
        ("127.0.0.1", Some("remote.example")),
    ] {
        let mut cmd = http_server(&p, host);
        if let Some(name) = allowed {
            cmd.env("XPO_MCP_ALLOWED_HOSTS", name);
        }
        let result = timeout(Duration::from_secs(2), cmd.output())
            .await
            .expect("server bound instead of refusing")
            .expect("launch HTTP");
        assert!(!result.status.success(), "{host} {allowed:?}: {result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("XPO_MCP_AUTH_TOKEN"),
            "{result:?}"
        );
    }
}

// Read the OS-assigned port after bind. Reserving and releasing a port races other tests.
async fn start_http(cmd: &mut AsyncCommand) -> (Child, u16) {
    let mut child = cmd.spawn().expect("launch HTTP");
    let mut lines = BufReader::new(child.stderr.take().expect("stderr")).lines();
    let port = timeout(FIVE_SECONDS, async {
        while let Some(line) = lines.next_line().await.expect("read HTTP startup") {
            if let Some((_, url)) = line.split_once("listening on ") {
                return url
                    .parse::<http::Uri>()
                    .expect("listener URL")
                    .port_u16()
                    .expect("listener port");
            }
            eprintln!("{line}");
        }
        panic!("HTTP server exited before listening");
    })
    .await
    .expect("HTTP startup timeout");
    (child, port)
}

async fn discover(port: u16, host: &str, headers: &[(&str, &str)], expected: u16) {
    let mut req = Request::post("/mcp")
        .header("Host", host)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", VERSION)
        .header("Mcp-Method", "server/discover");
    for &(key, value) in headers {
        req = req.header(key, value);
    }
    let body = request(1, "server/discover", json!({})).to_string();
    let req = req
        .body(Full::new(Bytes::from(body)))
        .expect("HTTP request");
    let (status, body) = timeout(FIVE_SECONDS, async {
        let stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        let (mut client, conn) = http1::handshake(TokioIo::new(stream))
            .await
            .expect("handshake");
        tokio::spawn(conn);
        let response = client.send_request(req).await.expect("POST discovery");
        (
            response.status(),
            response
                .into_body()
                .collect()
                .await
                .expect("read response")
                .to_bytes(),
        )
    })
    .await
    .expect("discovery timeout");
    assert_eq!(status, expected, "{host}: {body:?}");
    if expected == 200 {
        assert!(
            std::str::from_utf8(&body)
                .expect("HTTP body")
                .contains(VERSION),
            "{body:?}"
        );
    }
}

#[tokio::test]
async fn http_loopback_validates_host_and_origin() {
    let p = Project::new();
    let (mut child, port) = start_http(&mut http_server(&p, "127.0.0.1")).await;
    let local = format!("127.0.0.1:{port}");
    discover(port, &local, &[], 200).await;
    discover(port, "evil.example", &[], 403).await;
    for origin in ["https://evil.example", "null"] {
        discover(port, &local, &[("Origin", origin)], 403).await;
    }
    child.kill().await.expect("stop loopback server");
}

#[tokio::test]
async fn http_wildcard_requires_bearer_and_honors_trusted_host_and_origin() {
    let p = Project::new();
    let mut cmd = http_server(&p, "0.0.0.0");
    let token = uuid::Uuid::new_v4().to_string();
    cmd.env("XPO_MCP_AUTH_TOKEN", &token)
        .env("XPO_MCP_ALLOWED_HOSTS", "remote.example")
        .env("XPO_MCP_ALLOWED_ORIGINS", "https://trusted.example:443");
    let (mut child, port) = start_http(&mut cmd).await;
    let local = format!("127.0.0.1:{port}");
    let remote = format!("remote.example:{port}");
    let bearer = format!("Bearer {token}");
    let auth = ("Authorization", bearer.as_str());
    discover(port, &local, &[], 401).await;
    discover(port, &local, &[auth], 200).await;
    discover(port, &remote, &[auth], 200).await;
    discover(port, "evil.example", &[auth], 403).await;
    discover(
        port,
        &local,
        &[auth, ("Origin", "https://evil.example")],
        403,
    )
    .await;
    discover(
        port,
        &remote,
        &[auth, ("Origin", "https://trusted.example")],
        200,
    )
    .await;
    child.kill().await.expect("stop authenticated server");
}
