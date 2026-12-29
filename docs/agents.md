# AI agents

Butter lets AI agents such as Claude Code, opencode and Codex read your requests, send them and write their tests. You choose which environments they may send with, to which hosts, and what they may change. It is all off until you turn it on.

## Turning it on

1. In Settings (`Ctrl+,`), choose **Agents** and switch on **AI agents**.
2. Next to your agent, choose **Connect…**. Butter shows the lines it adds to the agent's own settings before it writes them.
3. Choose **Permissions for** your collection, and allow an environment.
4. Start the agent again, in the collection's folder or one above it.

From a terminal, `butter mcp setup` finds the agents you have and offers to connect each. Name one to connect only that:

<!-- demo: terminal -->

```sh
butter mcp setup codex
```

```output
/home/ada/.codex/config.toml
+ [mcp_servers.butter]
+ command = "butter"
+ args = ["mcp"]

Add Butter to Codex? [y/N] y
✓ Added. Start Codex again to use it.
```

<!-- end demo -->

The agent starts the [`butter mcp`](commands.md#butter-mcp) command, so `butter` has to be on your `PATH`. The app doesn't have to be open, unless you want to be [asked first](#being-asked-first). Any other agent that speaks the Model Context Protocol can use Butter too: give it the command `butter mcp`.

You can use several agents at once, or the same one in several terminals. The permissions are the collection's, so they are the same for all of them.

Then ask for what you want, such as:

> Write tests for the requests in `orders/`, following `openapi.yaml`. Use the local environment.

## What agents may do

The permissions are in the collection's settings, under **Agents**. They are kept on your computer, not in the collection, and only the app changes them. What you turn off stops at once.

### Environments

| Choice    | What agents may send                 |
|-----------|--------------------------------------|
| **Off**   | Nothing. This is where each one starts. |
| **Read**  | `GET`, `HEAD` and `OPTIONS` requests |
| **Ask**   | Every request, once you allow it     |
| **Allow** | Every request                        |

Turning an environment on fills in the hosts its requests go to at that moment. Agents can send to those hosts only, whatever an edited request, a script or a redirect says. Add or remove hosts as you need: `api.example.com` covers the usual ports, `localhost:8080` one port, and `*.example.com` every subdomain.

An environment [protected with a password](variables.md#protecting-an-environment-with-a-password) is never open to agents. That is the best place for production.

### Being asked first

With **Ask**, nothing is sent until you say so. The Agents bar turns yellow when an agent waits for you. Open it to see the request, with its address, headers and body, then choose **Allow once** or **Don't allow**.

- When several agents ask, each request waits by itself, with the agent's name.
- You have 50 seconds. No answer means no, and so does a collection that isn't open in the app.
- **Allow once** is for that one request, and for where its answers lead among the hosts you listed. In a run, you are asked about each request, and the run stops at the first one you don't allow.
- Secrets show as `[hidden by Butter]`, as the agent sees them.
- You aren't asked about a request that isn't allowed anyway, such as one to another host.

### File changes

| Choice         | What agents may change through Butter                   |
|----------------|---------------------------------------------------------|
| **None**       | Nothing                                                 |
| **Tests only** | Assertions and JavaScript tests. This is the default.   |
| **Everything** | Requests too: an agent can create and edit them         |

An agent can't write over a request or test that changed since it read it. What you switched off is kept, and so are comments in `.butter` files.

With **Everything**, agents still can't delete, rename or move a request, or write its scripts, settings or environments. Butter refuses a request that holds a secret written out, a file from outside the collection, or a variable of your shell.

> [!NOTE]
> The list of hosts limits what agents send, not what you send. Read a request an agent wrote before you send it yourself.

### What stays hidden

Butter fills in secrets when it sends a request, and hides their values in everything the agent gets back: bodies, headers, errors, test results and logs. Passwords, cookies, `Authorization` headers and common kinds of tokens are hidden too. Add the names of other headers and fields under **Also hide**.

Values from the collection's `.env` file aren't used unless you allow it, and the variables of your shell never are.

### Proxy and certificates

Agents' requests use the proxy and certificates you approved. When the collection's settings change, **Use for agents** approves the new ones. A server's certificate is always checked.

### Python scripts

Python scripts aren't sandboxed, so they never run for agents, even when you allowed them for yourself. JavaScript ones do.

## Seeing what agents do

While AI agents are on, the **Agents** bar is at the bottom of the sidebar. It lists what agents did with the collection, newest first, also while the app was closed. Drag its top edge to make it taller or lower, and double-click the edge for its usual height.

- A request that was sent opens as it does from the history, with its response.
- A change to a file opens with the lines that changed. **Undo change** puts the files back as they were, unless they changed again since.
- A request that was blocked says why.

The square button stops every agent, in every collection, in the middle of a run too, until you let them continue. A request already on its way may still arrive.

What agents send is also in the [history](customize.md#history), marked with a robot. The robot button above the history shows only those.

## The tools

| Tool                | What it does                                                      |
|---------------------|-------------------------------------------------------------------|
| `list_requests`     | Lists the requests, and what tests each has                       |
| `get_request`       | Reads one request                                                 |
| `list_environments` | Lists the environments the agent may use, with secrets by name    |
| `send_request`      | Sends one request, and says where it really went                  |
| `run_tests`         | Runs a folder or the whole collection                             |
| `get_specification` | Shows what the specification says about one operation              |
| `check_response`    | Compares the last response with the specification again            |
| `check_tests`       | Finds tests that can't fail, without sending                      |
| `list_untested`     | Lists operations and statuses no test covers                      |
| `test_guide`        | Tells the agent how to write good tests                           |
| `set_tests`         | Replaces a request's assertions or JavaScript tests               |
| `write_request`     | Creates a request, or edits one                                   |

Every answer to a send names the environment and the final address. Values that requests keep, such as the token of a login, last until the agent quits. They are kept apart for each environment, and other agents don't see them. A run stops after about 25 seconds, before agents stop waiting, and the agent goes on from there.

Most agents ask you before they use a tool that sends or writes. `codex exec` can't ask, so it refuses those tools until its settings for the server have `default_tools_approval_mode = "approve"`.

## Good tests

A test written from a response only says that nothing changed, bugs included. Give the agent your API's specification, or point it to the code. When the collection [names its specification](specification.md), every answer says how the response compares with it. Butter tells agents to report a difference between the two rather than write a test that accepts it, and, without a specification, to mark tests written from a response as unconfirmed. Agents can also find tests of theirs that [can't fail](scripts.md#tests-that-cant-fail). They are still an agent's tests: read them before you commit.

## What this doesn't protect against

> [!WARNING]
> These permissions prevent accidents. They aren't a wall around the agent.

They hold for what goes through Butter. An agent that can run commands runs them as you: it could use `curl`, or read the secrets of an unprotected environment from your keyring. A JavaScript test could also change a secret's letters around and print it, which Butter can't recognize.

- Protect production with a password, and use test accounts everywhere else.
- Look at what your agent lets commands do. Claude Code has a [sandbox](https://code.claude.com/docs/en/sandboxing) that is off until you turn it on, and Codex keeps commands off the network unless you allow it. opencode has [rules for commands](https://opencode.ai/docs/permissions/) and allows them all to begin with. Butter runs outside such limits, so it can be the one way out that you approved.
- Where a mistake would really hurt, make the server refuse it: an account that can only read, or a network the agent's computer isn't on.
