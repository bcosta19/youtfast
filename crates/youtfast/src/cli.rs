//! Production command line. The optional demo has separate capture options.
use super::Command;

const HELP: &str = "Usage: youtfast [--verbose] [--] [OPEN]
       youtfast reload-themes

  OPEN           A YouTube link or search text
  reload-themes  Refresh the running application's palettes
  --verbose      Enable redacted debug logs
  -h, --help     Print help
  -V, --version  Print version";

#[derive(Default)]
pub(super) struct Cli {
    pub(super) open: Option<String>,
    pub(super) verbose: bool,
    pub(super) command: Option<Command>,
}

enum Output {
    Help,
    Version,
    Invalid,
}

impl Cli {
    pub(super) fn parse() -> Self {
        match Self::args(std::env::args_os().skip(1)) {
            Ok(cli) => return cli,
            Err(Output::Help) => println!("{}\n\n{HELP}", env!("CARGO_PKG_DESCRIPTION")),
            Err(Output::Version) => println!("youtfast {}", env!("CARGO_PKG_VERSION")),
            Err(Output::Invalid) => {
                eprintln!("Invalid arguments.\n{HELP}");
                std::process::exit(2)
            }
        }
        std::process::exit(0)
    }

    fn args(args: impl IntoIterator<Item = std::ffi::OsString>) -> Result<Self, Output> {
        let mut cli = Self::default();
        let mut literal = false;
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let value = arg.into_string().map_err(|_| Output::Invalid)?;
            if !literal {
                match value.as_str() {
                    "-h" | "--help" => return Err(Output::Help),
                    "-V" | "--version" if cli.command.is_none() => return Err(Output::Version),
                    _ if cli.command.is_some() => return Err(Output::Invalid),
                    "--" => {
                        literal = true;
                        continue;
                    }
                    "--verbose" if !cli.verbose => {
                        cli.verbose = true;
                        continue;
                    }
                    "help" if !cli.verbose && cli.open.is_none() => {
                        if args
                            .next()
                            .is_some_and(|a| a != "reload-themes" && a != "help")
                            || args.next().is_some()
                        {
                            return Err(Output::Invalid);
                        }
                        return Err(Output::Help);
                    }
                    "reload-themes" if cli.open.is_none() && !cli.verbose => {
                        cli.command = Some(Command::ReloadThemes);
                        continue;
                    }
                    _ if value.starts_with('-') && value != "-" => return Err(Output::Invalid),
                    _ => {}
                }
            }
            if cli.open.replace(value).is_some() {
                return Err(Output::Invalid);
            }
        }
        Ok(cli)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn literal_search_and_commands_are_distinct() {
        let parse = |args: &[&str]| Cli::args(args.iter().map(std::ffi::OsString::from));
        assert!(matches!(
            parse(&["reload-themes"]),
            Ok(Cli {
                command: Some(Command::ReloadThemes),
                ..
            })
        ));
        for query in ["reload-themes", "--verbose", "-V", "help"] {
            assert_eq!(
                parse(&["--", query]).ok().unwrap().open.as_deref(),
                Some(query)
            );
        }
        assert!(parse(&["music", "--verbose"]).ok().unwrap().verbose);
        // As with Clap's `args_conflicts_with_subcommands`, a command name
        // after an option is a search.
        assert_eq!(
            parse(&["--verbose", "reload-themes"])
                .ok()
                .unwrap()
                .open
                .as_deref(),
            Some("reload-themes")
        );
        for bad in [
            &["one", "two"][..],
            &["--unknown"],
            &["reload-themes", "--verbose"],
            &["--verbose", "--verbose"],
        ] {
            assert!(matches!(parse(bad), Err(Output::Invalid)));
        }
    }
}
