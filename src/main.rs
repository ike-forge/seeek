use std::collections::BTreeMap;
use std::io::IsTerminal;
use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Arg, ArgAction, Command};
use seeek::app::Boot;
use seeek::config::{Config, Sources, example, user_path};
use seeek::location::Location;
use seeek::settings::{Kind, SETTINGS};
use seeek::theme::Depth;

fn command() -> Command {
    let mut command = Command::new("seeek")
        .version(env!("CARGO_PKG_VERSION"))
        .about("A yazi-like terminal explorer for S3")
        .after_help(
            "Every option is also a config key (underscores) and an environment variable (SEEEK_...).",
        )
        .arg(Arg::new("location").value_name("s3://BUCKET/PREFIX").help("open here"))
        .arg(
            Arg::new("config")
                .long("config")
                .value_name("PATH")
                .value_parser(clap::value_parser!(PathBuf))
                .help("layer this config file over the others [env: SEEEK_CONFIG]"),
        )
        .arg(
            Arg::new("config-dump")
                .long("config-dump")
                .action(ArgAction::SetTrue)
                .help("print the effective config and where each value comes from"),
        )
        .arg(
            Arg::new("config-default")
                .long("config-default")
                .action(ArgAction::SetTrue)
                .help("print a config template with every setting commented out"),
        );
    for s in SETTINGS {
        let mut arg = Arg::new(s.key).long(s.flag()).help(s.help).action(ArgAction::Set);
        arg = match s.kind {
            // `--anonymous` alone means true; `=` keeps a following location out of it.
            Kind::Bool => arg
                .num_args(0..=1)
                .require_equals(true)
                .default_missing_value("true")
                .value_name("true|false"),
            Kind::Int { .. } => arg.value_name("N"),
            Kind::Text | Kind::Choice(_) => arg.value_name("VALUE").allow_hyphen_values(s.secret),
        };
        command = command.arg(arg);
    }
    command
}

fn depth(env: &BTreeMap<String, String>) -> Depth {
    let has = |k: &str| env.get(k).is_some_and(|v| !v.is_empty());
    let colorterm = env.get("COLORTERM").map_or("", String::as_str);
    if has("NO_COLOR") {
        Depth::None
    } else if matches!(colorterm, "truecolor" | "24bit") || has("WT_SESSION") {
        Depth::True
    } else {
        Depth::Indexed
    }
}

fn main() -> Result<()> {
    let matches = command().get_matches();
    if matches.get_flag("config-default") {
        print!("{}", example());
        return Ok(());
    }
    let env: BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    let cwd = std::env::current_dir()?;
    let home = env.get("HOME").map(PathBuf::from);
    let explicit = matches
        .get_one::<PathBuf>("config")
        .cloned()
        .or_else(|| env.get("SEEEK_CONFIG").filter(|p| !p.is_empty()).map(PathBuf::from));
    let flags = SETTINGS
        .iter()
        .filter_map(|s| Some((s.key.to_owned(), matches.get_one::<String>(s.key)?.clone())))
        .collect();
    let config = Config::load(&Sources {
        explicit,
        user: user_path(&env),
        cwd: Some(cwd.clone()),
        home: home.clone(),
        flags,
        env: env.clone(),
    })?;
    if matches.get_flag("config-dump") {
        print!("{}", config.dump());
        return Ok(());
    }
    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        bail!("seeek needs a terminal; --help lists the options");
    }
    let boot = Boot {
        config,
        location: matches.get_one::<String>("location").map(|l| Location::parse(l)),
        depth: depth(&env),
        size: (80, 24),
        home: env.get("HOME").cloned(),
        cwd: cwd.to_string_lossy().into_owned(),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let result = runtime.block_on(seeek::run::run(boot, home, cwd));
    // Long enough for aborted downloads to remove their temporary files; a stuck
    // blocking task does not hold the exit.
    runtime.shutdown_timeout(std::time::Duration::from_millis(500));
    result
}
