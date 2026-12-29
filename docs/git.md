# Git and secrets

Butter runs your own `git`, so your credentials, SSH keys, hooks and settings work as they do in the terminal. A collection can be a repository of its own or one folder of a larger one.

## The Git panel

Open it with `Ctrl+Shift+G`. From there you can:

- see each changed file as a diff, with the changed words marked
- stage, unstage or discard whole files or single <abbr title="Changed lines that are next to each other in a file">hunks</abbr>
- commit or amend with `Ctrl+Enter`
- fetch, pull and push, with progress and a Stop button
- see every git command Butter ran, under **Commands**

When Git asks for a password, Butter shows a dialog and never keeps the answer.

The status bar shows the branch and what is left to push or pull, and the sidebar marks new, changed and conflicted requests. **Git history** in a request's menu lists the commits that changed it, and can restore an earlier version.

## Merge conflicts

A request changed on both sides of a merge is shown field by field, so you can take the URL from one side and the headers from the other. Other files open as text.

## Secrets

Mark a variable as secret and its file keeps only the name. The value goes to your system's <abbr title="Where your desktop keeps passwords, such as GNOME Keyring or KWallet">keyring</abbr> or, when none is running, to `.butter/secrets.json` in the collection, which is encrypted and ignored by Git. Butter also points out plain values that look like a token or password.

Programs you run can read your keyring. For an environment where that isn't enough, such as production, [protect it with a password](variables.md#protecting-an-environment-with-a-password).

Before a commit, Butter checks the staged changes for:

- values of your secret variables
- keys and tokens
- passwords in URLs
- Butter's own per-machine files

You can unstage each finding, turn it into a secret variable, or ignore it from then on.

The same check runs from the command line, as a pre-commit hook or in CI. It exits with an error when it finds something:

<!-- demo: terminal -->

```sh
butter check-secrets --staged
```

```output
environments/staging.butter:2:45  a password in a URL  ••••••••
orders/list-orders.butter:6:45    a GitHub token  ghp_••••••••

Found 2 possible secrets in 2 files.
```

<!-- end demo -->
