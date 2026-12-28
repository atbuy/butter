# Your first request

1. Open Butter from your app launcher, or run `butter-app`.
2. Choose **New collection…**, or **Import…** to bring in requests you already have.
3. Press `Ctrl+N` for a new request, type its URL and press `Ctrl+Enter` to send it.

## Read the response

The **Pretty** view goes by what came back: JSON and XML are indented, HTML is colored, pictures are shown and other files are listed byte by byte. The menu beside the status shows the format it found. Choose another one when a server labels its response wrongly; the choice stays with that request until you close Butter.

For a web page, there are two more ways to look at it:

- **HTML preview**, in the same menu, shows the page's text, headings, lists, tables and links. It loads nothing from the network and runs no scripts, so it is a safe way to read an error page.
- **Open in browser**, the button beside that menu, shows the page as it really looks. The browser loads its styles and pictures from the address it came from, and runs its scripts.

## The file you just made

Butter keeps each request as a small text file in the collection's folder. One that creates an order looks like this:

<!-- demo: request -->

```toml
name = "Create order"
method = "POST"
url = "{{baseUrl}}/orders"

assertions = [
  { check = "res.status", expect = "eq 201" },
]

[body]
type = "json"
content = '''
{
  "sku": "TPS-001",
  "quantity": 3
}
'''
```

`{{baseUrl}}` is a variable, so the same request can go to your own machine or to a server. The `assertions` are checked each time you send it. Edit the file in Butter or in any editor; the change shows up in the other.

## Next

- [Check the response](scripts.md) without writing code
- [Run the same checks in CI](ci.md)
- [Commit the collection](git.md) from the Git panel
