//! The `butter` command.

mod check_secrets;
mod confirm;
mod convert;
mod export;
mod fetch;
mod html;
mod import;
mod junit;
mod list;
mod mcp;
mod mock;
#[cfg(test)]
mod reference;
mod report;
mod run;
mod spec;
mod spec_across;
mod spec_sync;
mod style;
mod test;
mod update;

use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use butter_core::known::Known;
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};

/// A fast, Git-friendly HTTP client.
///
/// Butter sends HTTP requests kept as plain-text files in a collection
/// folder, so they can be reviewed and versioned with Git. Secrets stay on
/// this machine and never go into the files.
#[derive(Debug, Parser)]
#[command(name = "butter", version = butter_core::VERSION)]
struct Cli {
    #[command(subcommand)]
    command: Command,

    /// When to use colors
    #[arg(long, value_enum, default_value_t = ColorWhen::Auto, global = true)]
    color: ColorWhen,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Send a request, or every request in a folder, in collection order
    #[command(after_long_help = RUN_EXAMPLES)]
    Run(RunArgs),

    /// Run a collection's tests, for CI: reports, filters, rounds and data files
    #[command(after_long_help = TEST_EXAMPLES)]
    Test(TestArgs),

    /// Answer as the API would, from saved examples and the specification
    ///
    /// Starts a server on this computer that answers the requests of a
    /// collection, or the operations of an OpenAPI or Swagger file, for an app
    /// you are making or testing. Nothing is sent to the real API.
    #[command(after_long_help = MOCK_EXAMPLES)]
    Mock(MockArgs),

    /// Make a new, empty collection
    #[command(after_long_help = NEW_EXAMPLES)]
    New(NewArgs),

    /// List the collections Butter knows by name
    #[command(after_long_help = LIST_EXAMPLES)]
    List(ListArgs),

    /// Import an OpenAPI file, cURL commands, a HAR file or another collection
    #[command(after_long_help = IMPORT_EXAMPLES)]
    Import(ImportArgs),

    /// Convert a collection between Butter's format, .bru files and OpenCollection
    #[command(after_long_help = CONVERT_EXAMPLES)]
    Convert(ConvertArgs),

    /// Export a collection, or a folder of it, to another format
    #[command(after_long_help = EXPORT_EXAMPLES)]
    Export(ExportArgs),

    /// Look for secrets in what a commit would take, or in a collection's files
    #[command(after_long_help = CHECK_SECRETS_EXAMPLES)]
    CheckSecrets(CheckSecretsArgs),

    /// Compare a collection with the API description it was made from
    #[command(after_long_help = SPEC_EXAMPLES)]
    Spec(SpecArgs),

    /// Let AI agents use Butter, as far as you allow in the app
    #[command(after_long_help = MCP_EXAMPLES)]
    Mcp(McpArgs),

    /// Update Butter to its latest release
    ///
    /// Asks GitHub for the latest release, downloads it, checks its signature
    /// and puts it in place of the installed one: the app and the command, or
    /// only the command if that is what you have. If anything fails, the old
    /// version stays. Butter doesn't look for updates at any other time.
    ///
    /// `butter upgrade` does the same.
    #[command(visible_alias = "upgrade", after_long_help = UPDATE_EXAMPLES)]
    Update(UpdateArgs),

    /// Print a shell completion script
    #[command(after_long_help = COMPLETIONS_EXAMPLES)]
    Completions {
        /// The shell to complete for
        shell: clap_complete::Shell,
    },

    /// Print a manual page
    #[command(after_long_help = MAN_EXAMPLES)]
    Man {
        /// A command to print the page of, such as `run` or `spec-show`
        command: Option<String>,
    },
}

const MOCK_EXAMPLES: &str = "\
Examples:
  butter mock shop-api
  butter mock openapi.yaml
  butter mock shop-api --port 8080 --delay 400ms
  butter mock shop-api --answer \"Create order=Out of stock\"
  butter mock shop-api --answer \"GET /orders/{id}=404\"
  butter mock shop-api -- npm test

Which answer:
  The example saved from the same address, with the same query, comes first.
  Then the first example of the request that succeeded, or its first. Without
  examples, it is the first successful response of the specification, by its
  own example or made from its schemas. A request nothing fits gets a 404 that
  names the closest one.

Another answer:
  --answer sets it until the server stops. A single request can ask for one
  with a Prefer header: code=404 for a status, or example= and the name of an
  example.

While it runs:
  Examples and requests you change are read again within a second or two.
  Paths work with and without that of the API's address, such as /v1. Pages in
  a browser may read the answers, whatever address they are at. A value hidden
  in an example is sent as `hidden`.

Beside a command:
  What follows -- runs once the server answers, with its address in the
  BUTTER_MOCK_URL environment variable. When the command ends the server
  stops, and the exit code is the command's. The log goes to standard error.

Output for scripts:
  --output json prints a document per line: first one with the url, then one
  for each request.

Exit codes:
  2    the collection or file can't be read, the port is in use, or the
       command can't be run
  130  it was stopped with Ctrl+C";

#[derive(Debug, Args)]
pub struct MockArgs {
    /// The collection, or an OpenAPI or Swagger file; @name works too
    #[arg(default_value = ".")]
    path: PathBuf,

    /// The port to answer on; 0 for any that is free
    #[arg(short, long, value_name = "PORT", default_value_t = butter_core::mock::server::PORT)]
    port: u16,

    /// Wait before each answer, such as 400ms or 1.5s
    #[arg(long, value_name = "TIME", value_parser = parse_delay, default_value = "0")]
    delay: Duration,

    /// Always give this answer to a request: the name or status of an example,
    /// or a status the specification has. Can be given more than once
    #[arg(long, value_name = "REQUEST=ANSWER", value_parser = parse_answer)]
    answer: Vec<(String, String)>,

    /// Use this API description instead of the one the collection names
    #[arg(long, value_name = "FILE")]
    spec: Option<PathBuf>,

    /// Let other devices in your network use it, such as a phone
    #[arg(long)]
    lan: bool,

    /// Output format
    #[arg(short, long, value_enum, value_name = "FORMAT", default_value_t = Format::Pretty)]
    output: Format,

    /// Run this command beside the server, and stop with it
    #[arg(last = true, value_name = "COMMAND")]
    command: Vec<String>,
}

const CHECK_SECRETS_EXAMPLES: &str = "\
Examples:
  butter check-secrets --staged
  butter check-secrets apis/shop
  butter check-secrets apis/shop --output json

What is looked for:
  Secret values      the values of the collection's secret variables, as
                     kept on this machine, wherever they turn up
  Credentials        AWS, GitHub, GitLab, Slack, Stripe and Google keys and
                     tokens, secret API keys (sk-...), private keys, JSON Web
                     Tokens, bearer and basic credentials, passwords in URLs.
                     Variables in their place, such as {{token}}, are fine.
  Per-machine files  anything in a .butter folder, such as secrets.json and
                     local.json, which never belongs in a repository

What is read:
  With --staged, the lines the staged changes add, in every staged file of
  the repository: what the next commit would take. Lines already committed
  aren't checked again.
  Without it, the files of DIR that a commit could take: those Git knows and
  those it doesn't ignore. Outside Git, every file in DIR, apart from hidden
  folders and node_modules.

Ignored findings:
  Findings ignored in the app's Git panel are passed over here too, on the
  same machine. Values are never printed whole.

As a pre-commit hook:
  Save this as .git/hooks/pre-commit and make it executable:
    #!/bin/sh
    exec butter check-secrets --staged

Exit codes:
  0  nothing found
  1  something was found (listed)
  2  DIR can't be read, or --staged was given outside a Git repository";

#[derive(Debug, Args)]
struct CheckSecretsArgs {
    /// The collection or folder to check; @name works too
    #[arg(value_name = "DIR", default_value = ".")]
    dir: PathBuf,

    /// Check what is staged for the next commit, in the whole repository
    #[arg(long)]
    staged: bool,

    /// Output format
    #[arg(short, long, value_enum, value_name = "FORMAT", default_value_t = Format::Pretty)]
    output: Format,
}

const SPEC_EXAMPLES: &str = "\
Examples:
  butter spec untested shop-api
  butter spec show shop-api
  butter spec show shop-api/orders/create-order.butter
  butter spec show shop-api --operation \"POST /orders\"
  butter spec changes shop-api
  butter spec sync shop-api
  butter spec sync shop-api --fetch
  butter spec sync shop-api --fetch --env Staging
  butter spec compare shop-api Staging Local
  butter test shop-api --check-spec
  butter test shop-api --env Local --also-check Staging

Which specification:
  The file an OpenAPI or Swagger import came from. It is the `specification`
  line of collection.butter, or of a folder.butter for the requests inside: a
  path relative to the collection. Collections of .bru or OpenCollection files
  have it in spec-sync.json. When the file is outside the repository, it is
  remembered on this machine only. --spec gives another one.

A specification from an address:
  The line can be an address too, such as {{baseUrl}}/openapi.json. sync
  --fetch gets it and keeps a copy in the collection, to commit; everything
  else uses the copy, so nothing but --fetch needs a connection. When the
  address has variables, each environment has a copy of its own: --check-spec
  compares a response with the one of the environment it came from, and
  --also-check with the one of another, which gets no request. The
  requests follow one of them, named by the `specification_environment` line.
  Only the address is asked for: the collection's headers and auth aren't
  sent.

What counts as tested:
  A documented status counts when an assertion on res.status names it with eq
  or in, or when a line of a test script that speaks of a status does.

What sync does:
  It adds requests for new operations and puts changed values into those that
  are there. A value you edited stays yours, a request is never deleted, and
  tests, scripts and examples aren't touched. What the specification said is
  kept in spec-sync.json, to commit with the requests: that is how the next
  sync tells your edits from its changes.

What compare marks:
  What stops those who call the first environment once it has the second's
  version: something gone or moved, something new they must send, a value that
  is no longer accepted, or an answer that isn't what it was. The rest is
  listed too, and doesn't fail.

Exit codes:
  0  everything is tested, nothing changed or breaks callers, or it was done
  1  something isn't tested, changed or breaks callers (listed)
  2  there is no specification, or a file can't be read or written";

#[derive(Debug, Args)]
struct SpecArgs {
    #[command(subcommand)]
    command: SpecCommand,
}

#[derive(Debug, Subcommand)]
enum SpecCommand {
    /// List the operations and statuses no test covers
    Untested(UntestedArgs),
    /// List the operations, or show what the specification says about one
    Show(ShowArgs),
    /// List what changed in the specification and isn't in the requests
    Changes(ChangesArgs),
    /// Bring the requests in step with the specification
    Sync(SyncArgs),
    /// Compare the specifications of two environments
    ///
    /// Lists what changes for those who call FROM when it gets the version of
    /// TO, and marks what breaks them. Only the copies kept in the collection
    /// are read, and nothing is changed.
    #[command(override_usage = "butter spec compare [OPTIONS] [PATH] <FROM> <TO>")]
    Compare(CompareArgs),
}

#[derive(Debug, Args)]
struct CompareArgs {
    /// The two environments. Before them, the collection or a folder with a
    /// specification of its own, if that isn't the current one; @name works
    /// too
    #[arg(value_names = ["FROM", "TO"], required = true, num_args = 2..=3)]
    given: Vec<PathBuf>,

    /// Output format
    #[arg(short, long, value_enum, value_name = "FORMAT", default_value_t = Format::Pretty)]
    output: Format,
}

#[derive(Debug, Args)]
struct ChangesArgs {
    /// The collection, or a folder with a specification of its own; @name
    /// works too
    #[arg(value_name = "PATH", default_value = ".")]
    path: PathBuf,

    /// Use this specification rather than the collection's
    #[arg(long, value_name = "FILE")]
    spec: Option<PathBuf>,

    /// Output format
    #[arg(short, long, value_enum, value_name = "FORMAT", default_value_t = Format::Pretty)]
    output: Format,
}

#[derive(Debug, Args)]
struct SyncArgs {
    /// The collection, or a folder with a specification of its own; @name
    /// works too
    #[arg(value_name = "PATH", default_value = ".")]
    path: PathBuf,

    /// Use this specification rather than the collection's
    #[arg(long, value_name = "FILE")]
    spec: Option<PathBuf>,

    /// First fetch the specification from its address
    #[arg(long, conflicts_with = "spec")]
    fetch: bool,

    /// With --fetch: fetch it with this environment. The requests only
    /// change when it is the one they follow
    #[arg(short, long, value_name = "NAME", requires = "fetch")]
    env: Option<String>,

    /// With --fetch: don't ask, even with an environment that asks first
    #[arg(long, requires = "fetch")]
    yes: bool,
}

#[derive(Debug, Args)]
struct UntestedArgs {
    /// The collection, or a folder of it; @name works too
    #[arg(value_name = "PATH", default_value = ".")]
    path: PathBuf,

    /// Use this specification rather than the collection's
    #[arg(long, value_name = "FILE")]
    spec: Option<PathBuf>,

    /// Output format
    #[arg(short, long, value_enum, value_name = "FORMAT", default_value_t = Format::Pretty)]
    output: Format,
}

#[derive(Debug, Args)]
struct ShowArgs {
    /// The collection, a folder, or the request whose operation to show; @name
    /// works too
    #[arg(value_name = "PATH", default_value = ".")]
    path: PathBuf,

    /// The operation to show, such as "POST /orders", or its operationId
    #[arg(long, value_name = "OPERATION")]
    operation: Option<String>,

    /// Use this specification rather than the collection's
    #[arg(long, value_name = "FILE")]
    spec: Option<PathBuf>,
}

const MCP_EXAMPLES: &str = "\
Examples:
  butter mcp setup
  butter mcp setup claude-code
  butter mcp setup codex --remove

What it does:
  Without setup, this is the server an agent starts and talks to over
  standard input and output (the Model Context Protocol). You don't run it
  yourself. It uses the collection in the folder it is started in, or in one
  below it.

What agents may do:
  Nothing until you turn AI agents on in the app's settings. Then, for each
  collection, its Agents settings say which environments they may send with,
  to which hosts, and what they may change. No command changes that.

Exit codes:
  0  the agent went away, or setup is done
  2  AI agents are turned off, or an agent's settings can't be changed";

#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true)]
struct McpArgs {
    #[command(subcommand)]
    command: Option<McpCommand>,

    /// Look for collections in this folder
    #[arg(long, value_name = "DIR", default_value = ".")]
    dir: PathBuf,
}

#[derive(Debug, Subcommand)]
enum McpCommand {
    /// Add Butter to an agent's settings, showing the change first
    Setup(SetupArgs),
}

#[derive(Debug, Args)]
struct SetupArgs {
    /// The agent to add Butter to [default: each one found, asking first]
    #[arg(value_enum, value_name = "AGENT", hide_default_value = true)]
    agent: Option<Agent>,

    /// Remove Butter from the agent's settings
    #[arg(long, requires = "agent")]
    remove: bool,

    /// Make the change without asking
    #[arg(long, requires = "agent")]
    yes: bool,
}

/// An AI agent `butter mcp setup` knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Agent {
    #[value(alias = "claude")]
    ClaudeCode,
    #[value(name = "opencode")]
    OpenCode,
    Codex,
}

const NEW_EXAMPLES: &str = "\
Examples:
  butter new my-api
  butter new apis/shop --name \"Shop API\"
  butter new legacy --format bru
  butter new portable --format opencollection

Exit codes:
  0  the collection was made
  2  the folder has files in it, is inside another collection, or can't be written";

#[derive(Debug, Args)]
struct NewArgs {
    /// The folder to make it in: a new folder, or an empty one
    path: PathBuf,

    /// The collection's name [default: the folder's name]
    #[arg(long)]
    name: Option<String>,

    /// How requests are stored
    #[arg(long, value_enum, value_name = "FORMAT", default_value_t = FileFormat::Butter)]
    format: FileFormat,
}

const LIST_EXAMPLES: &str = "\
Examples:
  butter list
  butter list --output json
  butter run @shop-api/orders --env local

Exit codes:
  0  the collections were listed, or none are known
  2  wrong usage";

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Output format
    #[arg(short, long, value_enum, value_name = "FORMAT", default_value_t = Format::Pretty)]
    pub output: Format,
}

const IMPORT_EXAMPLES: &str = "\
Examples:
  butter import shop.json dev.json prod.json
  butter import workspace.yaml --into apis/shop --format bru
  butter import openapi.yaml --into apis/shop
  butter import http://localhost:8000/openapi.json --into @shop-api
  butter import session.har --type fetch --host api.shop.test
  butter import session.har --into shop/recorded --dry-run
  wl-paste | butter import - --into my-api
  butter import calls.sh --into my-api --report import-report.txt

What is read (each file is recognized by what it holds):
  cURL commands     one or more, as copied from a browser or written for
                    bash, Windows' cmd or PowerShell; each URL becomes a
                    request. Shell variables become {{process.env.NAME}}.
  HAR files         one request per entry, in a folder per host when there
                    are several. Responses and timings aren't imported, and
                    requests repeated with the same method, URL and body are
                    imported once.
  Collection files  format 2.0 and 2.1, with folders, auth, variables and
                    scripts at every level. Give their environment files
                    after them to import those too.
  Workspace exports version 4 (JSON or YAML) and 5 (YAML): folders,
                    requests, the base environment as the collection's
                    variables, and the other environments.
  API descriptions  OpenAPI 3.0 and 3.1, Swagger 2.0: a request per
                    operation, in a folder per tag, with examples or bodies
                    made from the schemas. Each server becomes an
                    environment with its baseUrl, and the security schemes
                    the collection's auth, with credentials as secrets to
                    fill in. Only references inside the file are followed.
                    One fetched from an address keeps it, for
                    `butter spec sync --fetch`.

Where it goes:
  --into names a collection, or one of its folders, to add the requests to,
  or a new or empty folder to make a collection in. Without it a new
  collection is made next to the file, named after the imported collection
  or the file. Added to an existing collection, an imported collection gets
  a folder of its own, holding its settings. Values marked secret go to the
  collection's secret store, never into its files.

Updating from an API description:
  Import a newer version where the first one went (--into the collection, or
  the folder it made) and only operations with no request yet are added. The
  requests already there are kept as they are, edits included; those whose
  operation gained parameters or body fields, and those whose operation is
  gone, are listed to review. --dry-run shows all of that without writing.

The report:
  not imported        something the source meant to send has no place in Butter
  changed             carried over in another form; the same is sent
  left out            not needed, such as options that only change what curl prints
  kept, not used yet  kept as written, but Butter doesn't use it yet, such
                      as OAuth 2.0 settings

Exit codes:
  0  everything was imported
  1  imported, but something couldn't be carried over (see the report)
  2  the source can't be read or imported, or the destination can't be used";

#[derive(Debug, Args)]
struct ImportArgs {
    /// The files to import, or - for standard input: cURL commands, a HAR file, a
    /// collection file with its environment files, a workspace export, or an OpenAPI or Swagger
    /// description, which can also be the address of one
    #[arg(required = true, value_name = "FILE|URL")]
    sources: Vec<PathBuf>,

    /// A collection or one of its folders, or a new folder for a new collection;
    /// @name works for a collection that is there
    #[arg(long, value_name = "DIR")]
    into: Option<PathBuf>,

    /// How a new collection stores requests [default: butter]
    #[arg(long, value_enum, value_name = "FORMAT")]
    format: Option<FileFormat>,

    /// A new collection's name [default: the imported collection's, or the file's name]
    #[arg(long)]
    name: Option<String>,

    /// HAR: only requests to this host, such as api.example.com or localhost:8080 (repeatable)
    #[arg(long = "host", value_name = "HOST")]
    hosts: Vec<String>,

    /// HAR: only requests of this kind (repeatable)
    #[arg(
        long = "type",
        value_name = "KIND",
        value_parser = parse_kind,
        help = "HAR: only requests of this kind (repeatable): fetch, document, script, \
                stylesheet, image, font, media, websocket or other"
    )]
    kinds: Vec<butter_core::import::har::Kind>,

    /// Show what would be imported without writing anything
    #[arg(long)]
    dry_run: bool,

    /// Also save the report of what was left out or changed to this file
    #[arg(long, value_name = "FILE")]
    report: Option<PathBuf>,

    /// Output format
    #[arg(short, long, value_enum, value_name = "FORMAT", default_value_t = Format::Pretty)]
    output: Format,
}

const CONVERT_EXAMPLES: &str = "\
Examples:
  butter convert apis/shop --to butter
  butter convert apis/shop --to bru --dry-run
  butter convert apis/shop --to opencollection
  butter convert apis/shop --to butter --into apis/shop-butter
  butter convert @shop-api --to bru --dry-run

Formats:
  butter          Butter's own .butter files (TOML), with scripts in .js
                  and .py files beside them
  bru             .bru files
  opencollection  OpenCollection .yml files (YAML), an open format other
                  API clients read too

What changes:
  Every request, folder, collection and environment file is written in the
  new format, in the same folder under the same name, and the old file is
  removed, so the change reads file by file in Git. Scripts move between
  the files' own blocks and the .js files beside .butter files. Secret
  values stay in the secret store, and .butter/local.json and other files
  are left alone.

Into a new folder:
  With --into the collection is written to a new folder instead, its other
  files and secret values copied along, and the original is left as it is.

Nothing lost unseen:
  Each new file is read back before anything is written. When something
  can't go into the other format, nothing is written unless --force is
  given.

The report:
  not carried over  something the new format can't hold, such as blocks
                    or keys Butter doesn't read
  changed           carried over in another form, such as comments dropped
  left out          not used, such as settings for an auth not chosen
  kept, not used    kept in its own file, but not used in the new format,
                    such as Python scripts beside .bru files

Exit codes:
  0  converted, with everything carried over
  1  something can't be carried over: nothing was written, or with --force,
     converted without it
  2  the collection can't be converted, or the new folder can't be used";

#[derive(Debug, Args)]
struct ConvertArgs {
    /// The collection folder; @name works too
    #[arg(value_name = "DIR")]
    collection: PathBuf,

    /// The format to convert to
    #[arg(long, value_enum, value_name = "FORMAT")]
    to: FileFormat,

    /// Write the converted collection to this new or empty folder, leaving the original as it is
    #[arg(long, value_name = "DIR")]
    into: Option<PathBuf>,

    /// Show what would change without writing anything
    #[arg(long)]
    dry_run: bool,

    /// Convert even when something can't be carried over
    #[arg(long)]
    force: bool,

    /// Output format
    #[arg(short, long, value_enum, value_name = "FORMAT", default_value_t = Format::Pretty)]
    output: Format,
}

const EXPORT_EXAMPLES: &str = "\
Examples:
  butter export apis/shop --to openapi --out shop.yaml
  butter export apis/shop/orders --to collection --out orders.json
  butter export apis/shop --to workspace --out - > shop.yaml
  butter export apis/shop --to bru --out ../shop-bru --include-secrets
  butter export apis/shop/orders --to opencollection --out ../orders
  butter export @shop-api --to openapi --out shop.yaml

Formats:
  bru             .bru files, in a new or empty folder
  opencollection  OpenCollection .yml files, in a new or empty folder
  workspace       a workspace export, version 5 (YAML)
  collection      a collection file, format 2.1 (JSON), with a file for
                  each environment beside it, named like
                  shop.local.environment.json
  openapi         an OpenAPI 3.1 description: YAML, or JSON when the file
                  name ends in .json

A folder:
  Give a folder inside the collection to export only what it holds. It goes
  out as a collection of its own, with the headers, auth, variables and
  scripts it inherits made its own, and the collection's environments.

Secrets:
  Secret values are left out: their variables are written empty, to fill
  in. With --include-secrets they are written into the file as plain text,
  or, for .bru and OpenCollection files, copied to the new collection's
  secret store.

The report:
  not exported    something the format can't hold, such as scripts in an
                  OpenAPI description
  changed         exported in another form, such as headers of folders
                  written into each request
  left out        not part of the format, such as credentials in an
                  OpenAPI description

Exit codes:
  0  exported, with everything in it
  1  exported, but something couldn't go into the format (listed)
  2  the collection can't be read, or the export can't be written";

#[derive(Debug, Args)]
struct ExportArgs {
    /// The collection's folder, or a folder inside it; @name works too
    #[arg(value_name = "DIR")]
    dir: PathBuf,

    /// The format to export to
    #[arg(long, value_enum, value_name = "FORMAT")]
    to: ExportFormat,

    /// The file to write, `-` for standard output, or for .bru and OpenCollection files a new or empty folder
    #[arg(long, value_name = "PATH")]
    out: PathBuf,

    /// Write secret values too, as plain text
    #[arg(long)]
    include_secrets: bool,

    /// Replace files that are there already
    #[arg(long)]
    force: bool,

    /// Output format of the summary
    #[arg(short, long, value_enum, value_name = "FORMAT", default_value_t = Format::Pretty)]
    output: Format,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ExportFormat {
    /// .bru files, in a folder
    Bru,
    /// OpenCollection files, in a folder
    #[value(name = "opencollection")]
    Opencollection,
    /// A workspace export, version 5 (YAML)
    Workspace,
    /// A collection file, format 2.1 (JSON)
    Collection,
    /// An OpenAPI 3.1 description
    Openapi,
}

fn parse_kind(text: &str) -> Result<butter_core::import::har::Kind, String> {
    text.parse()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum FileFormat {
    /// Butter's own `.butter` files (TOML)
    Butter,
    /// `.bru` files
    Bru,
    /// OpenCollection `.yml` files (YAML)
    #[value(name = "opencollection")]
    OpenCollection,
}

impl FileFormat {
    fn kind(self) -> butter_core::collection::Format {
        match self {
            FileFormat::Butter => butter_core::collection::Format::Butter,
            FileFormat::Bru => butter_core::collection::Format::Bru,
            FileFormat::OpenCollection => butter_core::collection::Format::OpenCollection,
        }
    }
}

/// `butter new`.
fn new(args: &NewArgs) -> Outcome {
    let path = std::path::absolute(&args.path).unwrap_or_else(|_| args.path.clone());
    let name = args.name.clone().unwrap_or_else(|| {
        path.file_name()
            .map_or_default(|n| n.to_string_lossy().into_owned())
    });
    let format = args.format.kind();
    match butter_core::collection::Collection::create(&path, &name, format) {
        Ok(()) => {
            list::remember_collection(&path, name.trim());
            println!(
                "Made the collection \u{201c}{}\u{201d} in {}",
                name.trim(),
                args.path.display()
            );
            Outcome::Passed
        }
        Err(err) => {
            report::usage_error(&format!(
                "can't make a collection in {}: {err}",
                args.path.display()
            ));
            Outcome::Usage
        }
    }
}

const COMPLETIONS_EXAMPLES: &str = "\
Examples:
  butter completions bash > ~/.local/share/bash-completion/completions/butter
  butter completions zsh > ~/.zfunc/_butter    (with fpath+=(~/.zfunc) in ~/.zshrc)
  butter completions fish > ~/.config/fish/completions/butter.fish";

const UPDATE_EXAMPLES: &str = "\
Examples:
  butter update
  butter update --check
  sudo /usr/local/bin/butter update

Your own builds:
  A build from source can be newer than the latest release. It is then left
  as it is.

Exit codes:
  0  Butter was updated, or is up to date
  1  the update failed; with --check, a newer release is out
  2  this copy of Butter can't update itself, or the command was wrong
  3  there was no usable response";

const MAN_EXAMPLES: &str = "\
Examples:
  butter man | man -l -
  butter man run > butter-run.1";

const TEST_EXAMPLES: &str = "\
Examples:
  butter test
  butter test apis/shop --env ci --reporter junit=reports/junit.xml
  butter test . --env staging --tag smoke --bail
  butter test . --env ci --env-var token -r html=report.html -r json=report.json
  butter test orders --data orders.csv --delay 200ms
  butter test . --tag smoke --at-once 8
  butter test . --env local --check-tests
  butter test . --include 'orders/**' --exclude '**/*-slow.butter'
  butter test @shop-api --env staging

What runs:
  Every request in PATH, in the order the app's tree shows them, with its
  scripts, assertions and tests, exactly as in the app's collection runner.
  Values scripts and captures set carry over to the next requests.

Reports:
  --reporter FORMAT writes a report to standard output, --reporter
  FORMAT=FILE to a file (its folder is made when needed). Give it several
  times for several reports. Readable lines are printed while the run goes,
  unless another report goes to standard output.
  pretty  readable lines, colored on a terminal, and the failures again at
          the end
  json    one JSON document: every request with its response, checks and
          script output, and the totals
  junit   JUnit XML, which CI systems show as test results: a suite for each
          request, a test case for each assertion and test
  html    one self-contained page to keep as a CI artifact: the summary,
          and each request that failed with its checks, logs and response
  Secret values are hidden in every report.

Choosing requests:
  --include and --exclude take patterns for request files, relative to the
  collection: * and ? within one folder or name, ** for any folders. A
  pattern that matches a folder takes everything in it. --tag runs requests
  with any of the tags given, --exclude-tag leaves them out. Tags are set in
  the request file:
    .butter  tags = [\"smoke\", \"orders\"]
    .bru     tags: [ smoke, orders ] in the meta block, one a line

Rounds and data files:
  --iterations N runs the requests N times. --data FILE runs them once for
  each row of a CSV file (its first line names the columns) or a JSON file
  (a list of objects). A row's values fill {{placeholders}}, winning over
  the environment, folder and request variables, and scripts read them as
  iteration data. --delay waits between two requests.

Checking the tests:
  --check-tests runs each request's assertions and JavaScript tests again on
  changed copies of its response: another status, a missing field, another
  type, other values. Nothing more is sent. A test that passes on all of them
  can't notice a broken API, and fails the request. What no test notices is a
  warning. Python tests aren't checked.

Several at once:
  --at-once N keeps up to N requests on their way at the same time, across
  rounds too. Each then starts from the values known when the run starts:
  what one request captures or sets isn't there for the others, and scripts
  can't choose the next request. Reports keep the usual order.

Secrets in CI:
  There is no keyring in CI, so give secret values with --env-var NAME,
  which sets the variable NAME to the value of the environment variable
  of the same name and keeps it out of the command line, or with
  --env-file FILE, a .env file of NAME=VALUE lines. These values win over every other and are hidden in all output
  when the environment marks the variable secret.

Protected environments:
  The secrets of an environment protected with a password in Butter's app
  can't be used here: give them all with --env-var or --env-file, or
  nothing is sent. Butter then asks before sending anything but GET, HEAD
  and OPTIONS requests. The protection is on this machine only, so CI isn't
  affected.

Asking before sending:
  An environment set in Butter's app to confirm before sending asks here
  too, once for the whole run. With no terminal to ask in, nothing is sent
  unless --yes is given. The setting stays on this machine, so CI never
  asks.

Python scripts:
  Python scripts aren't sandboxed, so they run only once allowed: Butter
  asks at a terminal and keeps the answer for the collection, and in CI
  --allow-python runs them. --python (or BUTTER_PYTHON) picks the Python:
  butter (an environment Butter makes for scripts, the default), project
  (the collection's .venv), system, pyenv[:VERSION], conda:ENV or a path.

Exit codes:
  0  every request passed: its assertions and tests when it has any,
     otherwise a 1xx, 2xx or 3xx response
  1  a request failed an assertion or test, got a 4xx or 5xx response
     with no assertions or tests to check it, could not be prepared, or
     one of its scripts failed
  2  wrong usage, a broken request file, no request matched the filters,
     the collection, environment or data file can't be used, a report
     can't be written, or sending or Python scripts weren't allowed
  3  a request got no response: DNS, connection, TLS or timeout";

const RUN_EXAMPLES: &str = "\
Examples:
  butter run users/get-user.bru --env local
  butter run orders --env staging --env-var token=abc123
  butter run users/get-user.bru -q --body | jq .name
  butter run . --env ci --output json > results.json
  butter run users/get-user.bru --env local --print curl
  butter run @shop-api/orders --env local

Printing requests:
  --print writes each request as code that sends it, in place of sending
  it: a cURL or HTTPie command, JavaScript fetch, or Python requests. The
  headers and auth from its folders and collection are included. Variables
  are filled in, or kept as {{name}} with --keep-vars; secret values stay
  as their {{name}} unless --show-secrets is given. Anything the language
  can't send, such as Digest auth in fetch, is noted in a comment.

Scripts and tests:
  JavaScript scripts run around each request, in a sandbox with no file,
  network or process access, each phase limited to 10 seconds and 256 MiB:
  pre-request    collection, then folders from the outside in, then the
                 request; they can change it, or skip it
  post-response  the request's, then its folders' from the inside out, then
                 the collection's, after its post-response variables
  assertions     the request's checks, such as res.status eq 200, with no
                 script: after the post-response scripts
  tests          collection, folders, request; each test(...) is listed
                 with its result, failed ones with what was expected and
                 skipped ones with their reason
  Scripts are the <name>.pre.js, .post.js and .test.js files beside a
  .butter file (collection.* and folder.* for those), or the script and
  tests blocks of a .bru file. Console output is shown under the request.
  Values scripts and post-response variables set carry over to the next
  requests of the run; an environment value set with { persist: true } is
  saved to the environment's file. Scripts can also stop the run or choose
  the request that runs next.
  Python scripts, the .pre.py, .post.py and .test.py files beside a .butter
  file, run after the JavaScript ones of the same place, with the same API
  and the same 10 seconds, but not sandboxed: they run only once allowed.
  Butter asks at a terminal and keeps the answer for the collection;
  --allow-python runs them without asking. --python (or BUTTER_PYTHON)
  picks the Python: butter (an environment Butter makes for scripts, the
  default), project (the collection's .venv), system, pyenv[:VERSION],
  conda:ENV or a path.

Protected environments:
  The secrets of an environment protected with a password in Butter's app
  can't be used here: give them all with --env-var or --env-file, or
  nothing is sent. Butter then asks before sending anything but GET, HEAD
  and OPTIONS requests. The protection is on this machine only, so CI isn't
  affected.

Asking before sending:
  An environment set in Butter's app to confirm before sending asks here
  too, once for the whole run. With no terminal to ask in, nothing is sent
  unless --yes is given. --print never asks, as it sends nothing.

Dynamic values:
  {{$uuid}}, {{$timestamp}}, {{$isoTimestamp}}, {{$randomInt}},
  {{$randomEmail}} and others are made new wherever they appear, each send.
  A variable with the same name is used instead. --timeline and JSON output
  list the values each request was sent with.

Authentication:
  Each request uses its own auth, or its folder's or collection's.
  Basic, Bearer, API key  set a header or a query parameter
  Digest, NTLM            answer the server's 401 challenge and send again;
                          NTLM always uses HTTP/1.1
  WSSE                    sets the X-WSSE header
  AWS Signature v4        signs the finished request; a named profile is read
                          from ~/.aws/credentials or ~/.aws/config, or the
                          files in AWS_SHARED_CREDENTIALS_FILE and AWS_CONFIG_FILE
  OAuth 2.0               not supported yet: the request isn't sent
  --raw shows every header each request was sent with.

Certificates:
  Servers are checked against the system's trusted certificates, and any
  given with --cacert. A trusted certificate is accepted as the server's own
  even when it was made as its own authority, as most self-signed ones are.
  CA files, certificates trusted and servers whose checks are skipped in
  Butter's app for a collection apply here too; they are kept on this
  machine in the collection's .butter/local.json. -k skips every check.

Client certificates:
  Servers that ask for a client certificate are shown the one set for
  them in Butter's app, its password taken from the collection's secret
  store. --cert shows another to every server instead; the password of an
  encrypted key or a PKCS#12 file is read from BUTTER_CERT_PASSWORD.

Proxies:
  Requests go through the proxy set for the collection in Butter's app, or
  else the one the environment sets: https_proxy or HTTPS_PROXY for https://
  URLs, http_proxy for http:// ones, ALL_PROXY for both when they aren't
  set, and NO_PROXY for the hosts reached directly. Those proxies never take
  localhost. --proxy sends every request through another; its password can
  be given in the URL or in BUTTER_PROXY_PASSWORD. --no-proxy lists hosts
  reached directly: names (and their subdomains), addresses, ranges such as
  10.0.0.0/8, any with :port, or * for all.
  http://     an HTTP proxy: plain requests are given to it, https:// ones
              go through a tunnel (CONNECT); Basic sign-in
  socks5://   a SOCKS5 proxy; Butter looks the host up
  socks5h://  a SOCKS5 proxy that looks the host up itself

Exit codes:
  0  every request passed: its assertions and tests when it has any,
     otherwise a 1xx, 2xx or 3xx response
  1  a request failed an assertion or test, got a 4xx or 5xx response
     with no assertions or tests to check it, could not be prepared, or
     one of its scripts failed
  2  wrong usage, the collection or environment can't be used, or sending
     or Python scripts weren't allowed
  3  a request got no response: DNS, connection, TLS or timeout";

#[derive(Debug, Args)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent switch"
)]
struct RunArgs {
    /// A request file, or a folder whose requests are all sent; @name works too
    path: PathBuf,

    #[command(flatten)]
    send: SendArgs,

    /// Print each response body
    #[arg(long)]
    body: bool,

    /// Print the raw request and response of every hop
    #[arg(long)]
    raw: bool,

    /// Print every hop with its timing, and the dynamic values sent
    #[arg(long)]
    timeline: bool,

    /// Print only what --body and --raw ask for, and errors
    #[arg(short, long)]
    quiet: bool,

    /// Output format
    #[arg(short, long, value_enum, value_name = "FORMAT", default_value_t = Format::Pretty)]
    output: Format,

    /// Stop at the first request that fails
    #[arg(long)]
    bail: bool,

    /// Print each request as code instead of sending it
    #[arg(
        long,
        value_name = "LANGUAGE",
        value_parser = parse_language,
        help = "Print each request as code instead of sending it: curl, httpie, fetch or python"
    )]
    print: Option<butter_core::snippet::Language>,

    /// With --print: keep variables as {{name}} instead of filling them in
    #[arg(long, requires = "print")]
    keep_vars: bool,

    /// With --print: fill in secret values too
    #[arg(long, requires = "print", conflicts_with = "keep_vars")]
    show_secrets: bool,
}

/// How requests are sent: the environment, values, and the connection.
/// `butter run` and `butter test` share them.
#[derive(Debug, Args)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent switch"
)]
struct SendArgs {
    /// The environment to use, by name
    #[arg(short, long, value_name = "NAME")]
    env: Option<String>,

    /// Set a variable, overriding every other value (repeatable)
    #[arg(
        long = "env-var",
        value_name = "NAME[=VALUE]",
        value_parser = parse_pair,
        help = "Set a variable, overriding every other value (repeatable). \
                NAME alone takes the value of the environment variable NAME"
    )]
    env_vars: Vec<(String, String)>,

    /// Set the variables in this file, one NAME=VALUE a line (repeatable)
    #[arg(long = "env-file", value_name = "FILE")]
    env_files: Vec<PathBuf>,

    /// Fail a request whose response isn't what the collection's
    /// specification says
    #[arg(long)]
    check_spec: bool,

    /// Check responses against this OpenAPI or Swagger file instead
    #[arg(long, value_name = "FILE")]
    spec: Option<PathBuf>,

    /// Fail a request that wouldn't work with this environment's
    /// specification, without sending anything there (repeatable)
    #[arg(long, value_name = "NAME", conflicts_with = "spec")]
    also_check: Vec<String>,

    /// Send without asking, even with an environment that asks first
    #[arg(long)]
    yes: bool,

    /// Give up on a request after this long, such as 30s or 500ms
    #[arg(long, value_name = "TIME", value_parser = parse_duration)]
    timeout: Option<Duration>,

    /// Don't follow redirects
    #[arg(long)]
    no_follow: bool,

    /// The most redirects to follow
    #[arg(long, value_name = "N", default_value_t = 10)]
    max_redirects: usize,

    /// Use HTTP/1.1 even when a server offers HTTP/2
    #[arg(long)]
    http1: bool,

    /// Skip TLS certificate checks
    #[arg(short = 'k', long)]
    insecure: bool,

    /// Also trust the certificate authorities in this PEM file
    #[arg(long, value_name = "FILE")]
    cacert: Option<PathBuf>,

    /// Show this client certificate to servers that ask
    #[arg(
        long,
        value_name = "FILE",
        help = "Show this client certificate to servers that ask: PEM (with its key, or see \
                --key) or PKCS#12. A password is read from BUTTER_CERT_PASSWORD"
    )]
    cert: Option<PathBuf>,

    /// The private key of --cert, when it is in a file of its own
    #[arg(long, value_name = "FILE", requires = "cert")]
    key: Option<PathBuf>,

    /// Send every request through this proxy
    #[arg(
        long,
        value_name = "URL",
        help = "Send every request through this proxy: http://, socks5:// or socks5h://, \
                with user:password@ when it wants them"
    )]
    proxy: Option<String>,

    /// Reach these hosts directly, not through the proxy
    #[arg(
        long = "no-proxy",
        value_name = "HOSTS",
        help = "Reach these hosts directly, not through the proxy: a list such as \
                \"localhost,.internal,10.0.0.0/8\", or * for all"
    )]
    no_proxy: Option<String>,

    /// The Python that runs Python scripts
    #[arg(
        long,
        value_name = "PYTHON",
        env = "BUTTER_PYTHON",
        value_parser = parse_python,
        help = "The Python that runs Python scripts: butter (Butter's own environment), project \
                (the collection's .venv), system, pyenv[:VERSION], conda:ENV, or a path"
    )]
    python: Option<butter_core::python::Choice>,

    /// Run the collection's Python scripts without asking
    #[arg(
        long,
        help = "Run the collection's Python scripts without asking. They aren't sandboxed: \
                allow only collections you trust"
    )]
    allow_python: bool,
}

#[derive(Debug, Args)]
struct TestArgs {
    /// The collection, a folder of it, or one request file; @name works too
    #[arg(default_value = ".")]
    path: PathBuf,

    #[command(flatten)]
    send: SendArgs,

    /// Also fail tests that would pass whatever the API answers
    #[arg(long)]
    check_tests: bool,

    /// A report to write: pretty, json, junit or html, to FILE or standard output (repeatable)
    #[arg(
        short,
        long = "reporter",
        value_name = "FORMAT[=FILE]",
        value_parser = parse_reporter,
        help_heading = "Reports",
        help = "A report to write: pretty, json, junit or html, to FILE or else standard \
                output (repeatable). Without any, pretty"
    )]
    reporters: Vec<ReporterArg>,

    /// In the pretty report, list only requests that fail
    #[arg(short, long, help_heading = "Reports")]
    quiet: bool,

    /// Run only request files that match this pattern, such as 'orders/**' (repeatable)
    #[arg(long, value_name = "PATTERN", help_heading = "Choosing requests")]
    include: Vec<String>,

    /// Leave out request files that match this pattern (repeatable)
    #[arg(long, value_name = "PATTERN", help_heading = "Choosing requests")]
    exclude: Vec<String>,

    /// Run only requests with one of these tags (repeatable, or a list such as smoke,auth)
    #[arg(
        long = "tag",
        value_name = "TAG",
        value_delimiter = ',',
        help_heading = "Choosing requests"
    )]
    tags: Vec<String>,

    /// Leave out requests with any of these tags (repeatable, or a list)
    #[arg(
        long = "exclude-tag",
        value_name = "TAG",
        value_delimiter = ',',
        help_heading = "Choosing requests"
    )]
    exclude_tags: Vec<String>,

    /// Stop at the first request that fails
    #[arg(long, help_heading = "Rounds")]
    bail: bool,

    /// Run the requests this many times
    #[arg(
        short = 'n',
        long,
        value_name = "N",
        default_value_t = 1,
        value_parser = clap::value_parser!(u32).range(1..=100_000),
        conflicts_with = "data",
        help_heading = "Rounds"
    )]
    iterations: u32,

    /// Wait this long between requests, such as 200ms or 1s
    #[arg(long, value_name = "TIME", value_parser = parse_delay, help_heading = "Rounds")]
    delay: Option<Duration>,

    /// Send up to this many requests at the same time
    #[arg(
        long,
        value_name = "N",
        default_value_t = 1,
        value_parser = clap::value_parser!(u32).range(1..),
        help_heading = "Rounds"
    )]
    at_once: u32,

    /// Run the requests once for each row of this CSV or JSON file
    #[arg(long, value_name = "FILE", help_heading = "Rounds")]
    data: Option<PathBuf>,
}

/// A report `butter test` writes, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReporterArg {
    pub format: ReportFormat,
    /// `None` for standard output.
    pub file: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportFormat {
    Pretty,
    Json,
    Junit,
    Html,
}

fn parse_reporter(text: &str) -> Result<ReporterArg, String> {
    let (name, file) = match text.split_once('=') {
        Some((name, file)) => {
            if file.trim().is_empty() {
                return Err(format!(
                    "`{text}` names no file: give FORMAT=FILE, or FORMAT alone for standard output"
                ));
            }
            (name, Some(PathBuf::from(file)))
        }
        None => (text, None),
    };
    let format = match name.trim().to_ascii_lowercase().as_str() {
        "pretty" => ReportFormat::Pretty,
        "json" => ReportFormat::Json,
        "junit" | "xml" => ReportFormat::Junit,
        "html" => ReportFormat::Html,
        other => {
            return Err(format!(
                "`{other}` is not a report format: choose pretty, json, junit or html"
            ));
        }
    };
    Ok(ReporterArg { format, file })
}

/// `Create order=Out of stock`, as the request and its answer.
fn parse_answer(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((request, answer)) if !request.trim().is_empty() && !answer.trim().is_empty() => {
            Ok((request.trim().to_owned(), answer.trim().to_owned()))
        }
        _ => Err("expected REQUEST=ANSWER, such as \"Create order=404\"".to_owned()),
    }
}

/// A wait between requests: 0 is allowed.
fn parse_delay(text: &str) -> Result<Duration, String> {
    if text
        .trim()
        .trim_end_matches(|c: char| c.is_ascii_alphabetic())
        .trim()
        .parse::<f64>()
        == Ok(0.0)
    {
        return Ok(Duration::ZERO);
    }
    parse_duration(text)
}

fn parse_language(text: &str) -> Result<butter_core::snippet::Language, String> {
    text.parse()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ColorWhen {
    #[value(help = "When writing to a terminal, unless NO_COLOR is set")]
    Auto,
    #[value(help = "Even when writing to a file or a pipe")]
    Always,
    #[value(help = "Plain text only")]
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// Readable, colored lines
    Pretty,
    /// One JSON document, for scripts
    Json,
}

#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// Only say whether a newer release is out
    #[arg(long)]
    pub check: bool,
}

/// How a run ended, as the process exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Outcome {
    Passed = 0,
    Failed = 1,
    Usage = 2,
    Network = 3,
}

fn parse_pair(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((name, value)) if !name.trim().is_empty() => {
            Ok((name.trim().to_owned(), value.to_owned()))
        }
        Some(_) => Err(format!("expected NAME=VALUE, got `{text}`")),
        None if text.trim().is_empty() => Err("expected NAME=VALUE, got nothing".to_owned()),
        // NAME alone: the value from the environment, which keeps secrets
        // out of the command line and its logs.
        None => {
            let name = text.trim();
            std::env::var(name)
                .map(|value| (name.to_owned(), value))
                .map_err(|_| {
                    format!(
                        "the environment variable {name} isn't set: set it, or give {name}=VALUE"
                    )
                })
        }
    }
}

fn parse_python(text: &str) -> Result<butter_core::python::Choice, String> {
    text.parse()
}

fn parse_duration(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let (number, unit) = text
        .find(|c: char| c.is_ascii_alphabetic())
        .map_or((text, "s"), |i| text.split_at(i));
    let number: f64 = number
        .trim()
        .parse()
        .map_err(|_| format!("`{text}` is not a time, such as 30s or 500ms"))?;
    let seconds = match unit {
        "ms" => number / 1000.0,
        "s" => number,
        "m" => number * 60.0,
        _ => return Err(format!("`{unit}` is not a unit: use ms, s or m")),
    };
    Duration::try_from_secs_f64(seconds)
        .ok()
        .filter(|d| !d.is_zero())
        .ok_or_else(|| format!("`{text}` is not a usable time"))
}

/// Prints the manual page of `butter`, or of one of its commands.
fn man(command: Option<&str>) -> Outcome {
    // `butter help` has no page of its own; `butter <command> --help` covers it.
    let mut cli = Cli::command().disable_help_subcommand(true);
    // Adds global options, such as --color, to every command.
    cli.build();
    let pages = man_pages(&cli);
    let (page, see_also) = match command {
        None => {
            let others: Vec<String> = cli
                .get_subcommands()
                .map(|c| format!("butter-{}(1)", c.get_name()))
                .collect();
            (cli, others.join(", "))
        }
        Some(name) => {
            let Some((_, page, parent)) = pages.iter().find(|(page, ..)| page == name) else {
                let names: Vec<&str> = pages.iter().map(|(name, ..)| name.as_str()).collect();
                report::usage_error(&format!(
                    "there is no command `{name}`: choose one of {}",
                    names.join(", ")
                ));
                return Outcome::Usage;
            };
            (
                (*page).clone().name(format!("butter-{name}")),
                format!("{parent}(1)"),
            )
        }
    };
    match render_man(&page, &see_also) {
        Ok(text) => {
            print!("{text}");
            Outcome::Passed
        }
        Err(err) => {
            report::usage_error(&format!("can't write the manual page: {err}"));
            Outcome::Usage
        }
    }
}

/// Every command with a page: its name, such as `spec-show` for `butter spec
/// show`, itself, and the page it belongs to.
fn man_pages(cli: &clap::Command) -> Vec<(String, &clap::Command, String)> {
    let mut pages = Vec::new();
    for command in cli.get_subcommands() {
        let name = command.get_name();
        pages.push((name.to_owned(), command, "butter".to_owned()));
        for part in command.get_subcommands() {
            if part.get_name() != "help" {
                let page = format!("{name}-{}", part.get_name());
                pages.push((page, part, format!("butter-{name}")));
            }
        }
    }
    pages
}

/// A manual page in roff, with the help's "Examples:" and "Exit codes:"
/// blocks as proper sections.
fn render_man(page: &clap::Command, see_also: &str) -> std::io::Result<String> {
    let man = clap_mangen::Man::new(page.clone())
        .source(format!("butter {}", butter_core::VERSION))
        .manual("Butter Manual");
    let mut out = Vec::new();
    man.render_title(&mut out)?;
    man.render_name_section(&mut out)?;
    man.render_synopsis_section(&mut out)?;
    man.render_description_section(&mut out)?;
    man.render_options_section(&mut out)?;
    if page.has_subcommands() {
        man.render_subcommands_section(&mut out)?;
    }
    if let Some(extra) = page.get_after_long_help() {
        out.extend(roff_sections(&extra.to_string()).bytes());
    }
    out.extend(format!(".SH \"SEE ALSO\"\n{}\n", roff_escape(see_also)).bytes());
    // Only the main page has a version; the generator requires one.
    if page.get_version().is_some() {
        man.render_version_section(&mut out)?;
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Turns blocks such as "Examples:\n  butter run ..." into roff sections.
fn roff_sections(text: &str) -> String {
    let mut out = String::new();
    for block in text.split("\n\n") {
        let mut lines = block.lines();
        let Some(title) = lines.next() else { continue };
        let title = match title.trim().trim_end_matches(':') {
            "Exit codes" => "EXIT STATUS".to_owned(),
            other => other.to_uppercase(),
        };
        let _ = write!(out, ".SH \"{title}\"\n.nf\n");
        for line in lines {
            out.push_str(&roff_escape(line.strip_prefix("  ").unwrap_or(line)));
            out.push('\n');
        }
        out.push_str(".fi\n");
    }
    out
}

/// Escapes text for roff: backslashes, hyphens, and lines starting with a dot.
fn roff_escape(text: &str) -> String {
    let escaped = text.replace('\\', "\\e").replace('-', "\\-");
    if escaped.starts_with('.') || escaped.starts_with('\'') {
        format!("\\&{escaped}")
    } else {
        escaped
    }
}

/// Puts a collection's folder in place of each `@name` given for one, so
/// that the commands only ever see paths.
fn resolve_names(command: &mut Command) -> Result<(), String> {
    let path = match command {
        Command::Run(args) => Some(&mut args.path),
        Command::Test(args) => Some(&mut args.path),
        Command::Mock(args) => Some(&mut args.path),
        Command::Import(args) => args.into.as_mut(),
        Command::Convert(args) => Some(&mut args.collection),
        Command::Export(args) => Some(&mut args.dir),
        Command::CheckSecrets(args) => Some(&mut args.dir),
        Command::Spec(args) => match &mut args.command {
            SpecCommand::Untested(args) => Some(&mut args.path),
            SpecCommand::Show(args) => Some(&mut args.path),
            SpecCommand::Changes(args) => Some(&mut args.path),
            SpecCommand::Sync(args) => Some(&mut args.path),
            SpecCommand::Compare(args) => match args.given.as_mut_slice() {
                [path, _, _] => Some(path),
                _ => None,
            },
        },
        Command::New(_)
        | Command::List(_)
        | Command::Mcp(_)
        | Command::Update(_)
        | Command::Completions { .. }
        | Command::Man { .. } => None,
    };
    let Some(path) = path else {
        return Ok(());
    };
    // A folder whose own name starts with @ is given as ./@name.
    let Some(reference) = path.to_str().filter(|text| text.starts_with('@')) else {
        return Ok(());
    };
    let known = butter_core::python::state_dir().map_or_default(|state| Known::load(&state));
    *path = known.resolve(reference).map_err(|err| err.to_string())?;
    Ok(())
}

fn main() -> ExitCode {
    // Stop quietly when the reader goes away, as in `butter man | head`.
    sigpipe::reset();
    let mut cli = Cli::parse();
    match cli.color {
        ColorWhen::Auto => {}
        ColorWhen::Always => anstream::ColorChoice::Always.write_global(),
        ColorWhen::Never => anstream::ColorChoice::Never.write_global(),
    }
    if let Err(message) = resolve_names(&mut cli.command) {
        report::usage_error(&message);
        return ExitCode::from(Outcome::Usage as u8);
    }
    let outcome = match cli.command {
        Command::Run(args) => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("the async runtime starts");
            runtime.block_on(run::run(args))
        }
        Command::Test(args) => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("the async runtime starts");
            runtime.block_on(test::test(args))
        }
        Command::Mock(args) => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("the async runtime starts");
            return runtime.block_on(mock::mock(args));
        }
        Command::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "butter", &mut std::io::stdout());
            Outcome::Passed
        }
        Command::New(args) => new(&args),
        Command::List(args) => list::list(&args),
        Command::Import(args) => import::import(&args),
        Command::Convert(args) => convert::convert(&args),
        Command::Export(args) => export::export(&args),
        Command::CheckSecrets(args) => check_secrets::check(&args),
        Command::Spec(args) => match &args.command {
            SpecCommand::Untested(args) => spec::untested(args),
            SpecCommand::Show(args) => spec::show(args),
            SpecCommand::Changes(args) => spec_sync::changes(args),
            SpecCommand::Sync(args) => spec_sync::sync(args),
            SpecCommand::Compare(args) => spec_across::compare(args),
        },
        Command::Mcp(args) => match &args.command {
            Some(McpCommand::Setup(setup)) => mcp::setup::setup(setup),
            None => mcp::serve(&args.dir),
        },
        Command::Update(args) => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("the async runtime starts");
            runtime.block_on(update::update(&args))
        }
        Command::Man { command } => man(command.as_deref()),
    };
    ExitCode::from(outcome as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_times() {
        assert_eq!(parse_duration("30"), Ok(Duration::from_secs(30)));
        assert_eq!(parse_duration("1.5s"), Ok(Duration::from_millis(1500)));
        assert_eq!(parse_duration("250ms"), Ok(Duration::from_millis(250)));
        assert_eq!(parse_duration("2m"), Ok(Duration::from_secs(120)));
        assert!(parse_duration("0").is_err());
        assert!(parse_duration("soon").is_err());
        assert!(parse_duration("5h").is_err());
    }

    #[test]
    fn parses_pairs() {
        assert_eq!(parse_pair("a=b=c"), Ok(("a".into(), "b=c".into())));
        assert_eq!(parse_pair("empty="), Ok(("empty".into(), String::new())));
        assert!(parse_pair("=x").is_err());
        assert!(parse_pair("").is_err());
        let err = parse_pair("BUTTER_SURELY_NOT_SET_42").unwrap_err();
        assert_eq!(
            err,
            "the environment variable BUTTER_SURELY_NOT_SET_42 isn't set: set it, or give BUTTER_SURELY_NOT_SET_42=VALUE"
        );
        let path = std::env::var("PATH").unwrap();
        assert_eq!(parse_pair("PATH"), Ok(("PATH".into(), path)));
    }

    #[test]
    fn parses_reporters() {
        assert_eq!(
            parse_reporter("junit=out/results.xml"),
            Ok(ReporterArg {
                format: ReportFormat::Junit,
                file: Some("out/results.xml".into())
            })
        );
        assert_eq!(
            parse_reporter("HTML"),
            Ok(ReporterArg {
                format: ReportFormat::Html,
                file: None
            })
        );
        assert!(parse_reporter("junit=").is_err());
        assert_eq!(
            parse_reporter("tap").unwrap_err(),
            "`tap` is not a report format: choose pretty, json, junit or html"
        );
        assert_eq!(parse_delay("0"), Ok(Duration::ZERO));
        assert_eq!(parse_delay("0ms"), Ok(Duration::ZERO));
        assert_eq!(parse_delay("250ms"), Ok(Duration::from_millis(250)));
    }
}
