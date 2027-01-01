//! Local configuration commands. No model, browser connection or voice pipeline.
use crate::{
    config::Config,
    scopes,
    types::{Plan, Step, Workspace},
};
use anyhow::{bail, Context, Result};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use toml_edit::{value, Array, DocumentMut, Item, Table};

#[derive(Debug, clap::Subcommand)]
pub enum Command {
    Inspect {
        #[arg(long)]
        browser: Option<String>,
    },
    /// Register a browser connection and choose the default.
    Setup,
    /// Probe a configured connection using read-only operations.
    Probe {
        connection: String,
    },
    Browsers,
    Profiles,
    Scope {
        #[command(subcommand)]
        action: Action,
    },
    /// Resolve a shortcut locally without opening a tab.
    Route {
        utterance: String,
    },
}
#[derive(Debug, clap::Subcommand)]
pub enum Action {
    List,
    Add,
    Edit { name: String },
    Default { name: String },
    Remove { name: String },
}

fn inventory(profiles: bool) {
    let roots = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .map(|key| PathBuf::from(std::env::var_os(key).unwrap_or_default()));
    for (exe, path, data) in [
        (
            "chrome",
            r"Google\Chrome\Application",
            r"Google\Chrome\User Data",
        ),
        (
            "brave",
            r"BraveSoftware\Brave-Browser\Application",
            r"BraveSoftware\Brave-Browser\User Data",
        ),
        (
            "msedge",
            r"Microsoft\Edge\Application",
            r"Microsoft\Edge\User Data",
        ),
        ("vivaldi", r"Vivaldi\Application", r"Vivaldi\User Data"),
        ("opera", r"Programs\Opera", r"Opera Software\Opera Stable"),
        ("firefox", "Mozilla Firefox", r"Mozilla\Firefox\Profiles"),
        ("zen", "Zen Browser", r"zen\Profiles"),
    ] {
        let gecko = matches!(exe, "firefox" | "zen");
        let base = if gecko || exe == "opera" {
            "APPDATA"
        } else {
            "LOCALAPPDATA"
        };
        let root = PathBuf::from(std::env::var_os(base).unwrap_or_default()).join(data);
        if !profiles {
            if let Some(file) = roots
                .iter()
                .map(|r| r.join(path).join(format!("{exe}.exe")))
                .find(|p| p.is_file())
            {
                println!("{}  {}  {}", exe, file.display(), root.display())
            }
        } else if gecko {
            for entry in fs::read_dir(root)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().is_dir())
            {
                println!("{exe}  {}", entry.path().display())
            }
        } else {
            print_profiles(exe, &root)
        }
    }
}
fn print_profiles(name: &str, root: &Path) {
    if let Some(state) = fs::read(root.join("Local State"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    {
        if let Some(profiles) = state
            .pointer("/profile/info_cache")
            .and_then(|v| v.as_object())
        {
            for folder in profiles.keys() {
                println!(
                    "{name}  {folder}  {}{}",
                    root.display(),
                    if profiles.len() > 1 {
                        "  (shared root)"
                    } else {
                        ""
                    }
                )
            }
        }
    }
}

fn prompt(label: &str, default: &str) -> Result<String> {
    print!("{label} [{default}] ");
    io::stdout().flush()?;
    let mut line = String::new();
    if io::stdin().read_line(&mut line)? == 0 {
        bail!("cancelled, no settings written")
    }
    Ok(if line.trim().is_empty() {
        default.to_owned()
    } else {
        line.trim().to_owned()
    })
}
fn save(path: &Path, doc: DocumentMut, original: &str) -> Result<()> {
    let text = doc.to_string();
    Config::from_toml_str(&text)?;
    anyhow::ensure!(
        fs::read_to_string(path)? == original,
        "config changed while editing"
    );
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    out.write_all(text.as_bytes())?;
    out.sync_all()?;
    drop(out);
    fs::rename(tmp, path)?;
    println!("Saved {}", path.display());
    Ok(())
}
fn set_default(doc: &mut DocumentMut, name: &str) {
    doc["general"]
        .as_table_like_mut()
        .unwrap()
        .remove("default_workspace");
    doc["general"]["default_scope"] = value(name);
}
fn setup(doc: &mut DocumentMut, cfg: &Config) -> Result<()> {
    inventory(false);
    inventory(true);
    let name = prompt(
        "Connection ID (existing or new)",
        cfg.general.default_workspace.name(),
    )?;
    let id = Workspace::try_from(name.clone()).map_err(anyhow::Error::msg)?;
    if !cfg.browsers.contains_key(&id) {
        let exe = prompt("Executable name or path", &format!("{name}.exe"))?;
        let gecko =
            exe.to_lowercase().ends_with("firefox.exe") || exe.to_lowercase().ends_with("zen.exe");
        let protocol = prompt("Protocol (cdp/bidi)", if gecko { "bidi" } else { "cdp" })?;
        let mut b = Table::new();
        b["executable"] = value(exe);
        b["protocol"] = value(&protocol);
        if protocol == "bidi" {
            b["port"] = value(prompt("Local port", "9222")?.parse::<i64>()?);
        } else {
            b["user_data_dir"] = value(prompt("User data directory", "")?);
        }
        let profile = prompt(
            "Pin profile (CDP folder name or Gecko absolute path, blank disables pin)",
            "",
        )?;
        if !profile.is_empty() {
            b["profile"] = value(profile)
        }
        doc["browsers"][&name] = Item::Table(b);
    }
    if prompt(
        "Route unmatched sites here instead of using legacy work/personal rules? y/n",
        "y",
    )? == "y"
    {
        set_default(doc, &name)
    }
    Ok(())
}
fn edit(doc: &mut DocumentMut, cfg: &Config, edit: Option<String>) -> Result<()> {
    let editing = edit.is_some();
    let name = match edit {
        Some(s) => s,
        None => prompt("Scope name", "")?,
    };
    let id = Workspace::try_from(name.clone()).map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        cfg.scopes.contains_key(&id) == editing,
        "scope already exists or edit target missing"
    );
    let mut table = if editing {
        doc["scopes"][&name]
            .clone()
            .into_table()
            .ok()
            .context("expected a scope table")?
    } else {
        Table::new()
    };
    let browser = prompt(
        "Connection",
        table
            .get("browser")
            .and_then(Item::as_str)
            .unwrap_or(cfg.general.default_workspace.name()),
    )?;
    table["browser"] = value(browser);
    let profile = prompt(
        "Profile or - to clear",
        table.get("profile").and_then(Item::as_str).unwrap_or(""),
    )?;
    if profile.is_empty() || profile == "-" {
        table.remove("profile");
    } else {
        table["profile"] = value(profile)
    }
    for key in ["aliases", "sites", "domains", "keywords"] {
        let old = table
            .get(key)
            .and_then(Item::as_array)
            .into_iter()
            .flat_map(|a| a.iter())
            .filter_map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let list = prompt(&format!("{key} (comma separated, - clears)"), &old)?;
        let items: Array = list
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "-")
            .collect();
        table[key] = value(items);
    }
    if doc.get("scopes").is_none() {
        doc["scopes"] = Item::Table(Table::new());
    }
    doc["scopes"][&name] = Item::Table(table);
    Ok(())
}
fn explain(input: &str, cfg: &Config) -> Result<()> {
    let mut plan = crate::tier0::match_tier0(input, &cfg.aliases)
        .map(Plan::from)
        .or_else(|| crate::templates::match_template(input, &cfg.templates))
        .or_else(|| crate::recipes::match_recipe(input, &cfg.templates))
        .or_else(|| match crate::intent::interpret(input, cfg) {
            Ok(Some(crate::adapters::Resolution::Plan(p))) => Some(p),
            _ => None,
        })
        .context("no deterministic navigation route")?;
    scopes::route(cfg, input, None, &mut plan).map_err(anyhow::Error::msg)?;
    for step in plan.steps {
        if let Step::Open {
            target, workspace, ..
        } = step
        {
            let b = &cfg.browsers[&workspace];
            println!(
                "{}  {}  {}  {}",
                workspace.name(),
                b.process(workspace),
                b.profile.as_deref().unwrap_or("unpinned"),
                target
            );
            return Ok(());
        }
    }
    bail!("command has no navigation step")
}
pub fn run(cmd: Command, cfg: &Config, path: &Path) -> Result<()> {
    match cmd {
        Command::Inspect { .. } | Command::Probe { .. } => unreachable!(),
        Command::Route { utterance } => return explain(&utterance, cfg),
        Command::Browsers | Command::Profiles => {
            let profiles = matches!(cmd, Command::Profiles);
            inventory(profiles);
            for (&id, b) in &cfg.browsers {
                if profiles {
                    if !b.bidi(id) {
                        print_profiles(id.name(), Path::new(&b.user_data_dir))
                    }
                    if let Some(p) = &b.profile {
                        println!("{} pinned to {p}", id.name())
                    }
                } else {
                    let status = if b.launch_account.is_some() {
                        "Chrome launch only".into()
                    } else if b.bidi(id) {
                        format!("BiDi localhost:{}", b.port.unwrap_or(9222))
                    } else if b.profile.as_ref().is_some_and(|p| {
                        !crate::drivers::cdp::profile_matches(Path::new(&b.user_data_dir), p)
                    }) {
                        "CDP profile unavailable or ambiguous".into()
                    } else if crate::drivers::cdp::read_devtools_ws_url(Path::new(&b.user_data_dir))
                        .is_ok()
                    {
                        "CDP port file present".into()
                    } else {
                        "CDP port file missing".into()
                    };
                    println!("{}  {}  {status}", id.name(), b.process(id))
                }
            }
            return Ok(());
        }
        Command::Scope {
            action: Action::List,
        } => {
            println!(
                "Default connection  {}",
                cfg.general.default_workspace.name()
            );
            for (name, s) in &cfg.scopes {
                println!(
                    "{}  {}  aliases {:?}  sites {:?}  domains {:?}  keywords {:?}",
                    name.name(),
                    s.browser.name(),
                    s.aliases,
                    s.sites,
                    s.domains,
                    s.keywords
                )
            }
            return Ok(());
        }
        _ => (),
    }
    let original = fs::read_to_string(path)?;
    let mut doc = original.parse::<DocumentMut>()?;
    match cmd {
        Command::Setup => setup(&mut doc, cfg)?,
        Command::Scope { action } => match action {
            Action::Add => edit(&mut doc, cfg, None)?,
            Action::Edit { name } => edit(&mut doc, cfg, Some(name))?,
            Action::Default { name } => {
                scopes::lookup(&name).context("unknown scope")?;
                set_default(&mut doc, &name)
            }
            Action::Remove { name } => {
                doc.get_mut("scopes")
                    .and_then(Item::as_table_like_mut)
                    .and_then(|t| t.remove(&name))
                    .context("unknown scope")?;
            }
            Action::List => unreachable!(),
        },
        _ => unreachable!(),
    }
    save(path, doc, &original)
}
