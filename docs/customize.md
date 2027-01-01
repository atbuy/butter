# Themes, shortcuts and history

## Themes

Butter comes with twelve themes, each in light and dark: Butter, Slate, Sage, Plum, Clay, Rose, Tide, Ink, which has the strongest contrast, versions of Nord, Gruvbox and Catppuccin, and Ilford, which comes with a logo of its own. Choose one in Settings (`Ctrl+,`). Settings can also turn off most motion, and the line in the [environment's color](collection-files.md#color) under the header.

To add your own, put a JSON file in `~/.config/butter/themes`. It needs only the colors you want to change; the rest come from the Butter theme. The [built-in themes](https://github.com/atbuy/butter/tree/main/crates/butter-app/assets/themes) show every color's name.

## Zoom

`Ctrl++` and `Ctrl+-` make everything in the window larger or smaller, from 50% to 200%, and `Ctrl+Alt+0` goes back to 100%. The zoom is also in Settings, under Appearance, and Butter remembers it. While it isn't 100%, it is shown at the bottom right: click it to go back.

## Panels

Drag the line between two panels to give one more room, such as between a request and its response, or beside the list of changes in the Git panel. Butter remembers where you left it, and a double click puts it back.

## Shortcuts

Change any shortcut in Settings by pressing the new keys. These are some of the defaults, and [Shortcuts](shortcuts.md) has them all:

| Keys               | What they do                        |
|--------------------|-------------------------------------|
| `Ctrl+P`           | Search requests and commands        |
| `Ctrl+Enter`       | Send the request                    |
| `Ctrl+S`           | Save                                |
| `Ctrl+N`           | New request                         |
| `Ctrl+L`           | Go to the URL                       |
| `Ctrl+E`           | Choose an environment               |
| `Ctrl+Shift+O`     | Switch to another collection        |
| `Ctrl+H`           | Show the history or the requests    |
| `Ctrl+B`           | Show or hide the sidebar            |
| `Ctrl+Shift+G`     | Open the Git panel                  |
| `Ctrl+Shift+Enter` | Run the collection                  |

Drag the sidebar's edge to make it wider or narrower, and double-click it to go back to the usual width. Butter remembers the width.

In a narrow window the response goes below the request, and beside it again when there is room. The runner and the **API spec** tab do the same with their lists and what is selected in them. Drag the line between the two to give one more space.

Settings also has Vim keys for the editors, and lets you choose between tabs, a preview tab or no tabs. The About page has Butter's version and [updates](install.md#update).

## History

Every request you send is kept on your computer with its response, grouped by day and searchable. Open an entry to see what came back, or restore it into the request's editor. A collection run is kept as one entry. What [AI agents](agents.md#seeing-what-agents-do) send is kept too, marked with a robot.

Secret values are masked before anything is written. You can switch history off in Settings.
