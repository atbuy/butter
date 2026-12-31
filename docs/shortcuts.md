# Shortcuts

Every key Butter uses. You can change them in Settings (`Ctrl+,`) by pressing the new keys, except [those that stay the same](#keys-that-stay-the-same).

Your own keys are kept in `~/.config/butter/keybindings.json`, which holds only what you changed. A command can have one key, several, or none:

```json
{
  "closeTab": "ctrl-f4",
  "nextTab": ["ctrl-tab", "alt-right"],
  "quit": null
}
```

<!-- Written from Butter's code. To update it: UPDATE_DOCS=1 cargo test docs -->

<!-- demo: shortcuts -->

## General

| Keys                 | What they do                          | Where                  | Name in the file     |
|----------------------|---------------------------------------|------------------------|----------------------|
| `Ctrl+P`             | Search requests and commands          | Main window and search | `commandPalette`     |
| `Ctrl+,`             | Open settings                         | Main window            | `openSettings`       |
| None                 | Check for updates                     | Main window            | `checkForUpdates`    |
| `Ctrl+O`             | Open collection                       | Main window            | `openCollection`     |
| `Ctrl+Shift+O`       | Switch collection                     | Main window            | `switchCollection`   |
| `Ctrl+Alt+N`         | New collection                        | Main window            | `newCollection`      |
| `Ctrl+Alt+I`         | Import                                | Main window            | `import`             |
| `Ctrl+B`             | Show or hide the sidebar              | Main window            | `toggleSidebar`      |
| `Ctrl+H`             | Show the history or the requests      | Main window            | `toggleHistory`      |
| `Ctrl+E`             | Choose environment                    | Main window            | `chooseEnvironment`  |
| `Ctrl+Shift+E`       | Edit environments                     | Main window            | `editEnvironments`   |
| None                 | Export the collection                 | Main window            | `exportCollection`   |
| None                 | Convert the collection                | Main window            | `convertCollection`  |
| None                 | Collection settings                   | Main window            | `collectionSettings` |
| None                 | Remove the collection from Butter     | Main window            | `removeCollection`   |
| None                 | Switch between system, light and dark | Main window            | `cycleAppearance`    |
| `Ctrl++` or `Ctrl+=` | Zoom in                               | Everywhere             | `zoomIn`             |
| `Ctrl+-`             | Zoom out                              | Everywhere             | `zoomOut`            |
| `Ctrl+Alt+0`         | Reset zoom                            | Everywhere             | `resetZoom`          |
| `Ctrl+Q`             | Quit                                  | Everywhere             | `quit`               |
| `Ctrl+0`             | Go to the requests                    | Main window            | `focusSidebar`       |
| `Ctrl+Shift+G`       | Open the Git panel                    | Main window            | `showGitPanel`       |
| None                 | Open the API spec                     | Main window            | `showApiSpec`        |
| None                 | Open the mock server                  | Main window            | `showMockServer`     |
| None                 | Start or stop the mock server         | Main window            | `toggleMockServer`   |
| `Ctrl+Enter`         | Commit                                | Git panel              | `commitChanges`      |

## Requests

| Keys               | What they do                         | Where                        | Name in the file       |
|--------------------|--------------------------------------|------------------------------|------------------------|
| `Ctrl+Enter`       | Send request                         | Main window and search       | `sendRequest`          |
| `Ctrl+Alt+Enter`   | Send request several times           | Main window                  | `sendSeveral`          |
| `Ctrl+Alt+E`       | Compare two environments             | Main window                  | `compareEnvironments`  |
| `Ctrl+Shift+Enter` | Run the collection, or the run shown | Main window                  | `runCollection`        |
| `Ctrl+Shift+Enter` | Run folder                           | Sidebar                      | `runFolder`            |
| `Ctrl+S`           | Save                                 | Main window and Environments | `saveRequest`          |
| `Ctrl+N`           | New request                          | Main window                  | `newRequest`           |
| `Ctrl+Shift+N`     | New folder                           | Main window                  | `newFolder`            |
| `Ctrl+1`           | Show the params                      | Main window                  | `showParams`           |
| `Ctrl+2`           | Show the body                        | Main window                  | `showBody`             |
| `Ctrl+3`           | Show the headers                     | Main window                  | `showHeaders`          |
| `Ctrl+4`           | Show the auth                        | Main window                  | `showAuth`             |
| `Ctrl+5`           | Show the variables                   | Main window                  | `showVars`             |
| `Ctrl+6`           | Show the scripts                     | Main window                  | `showScript`           |
| `Ctrl+7`           | Show the tests                       | Main window                  | `showTests`            |
| `Ctrl+8`           | Show the docs                        | Main window                  | `showDocs`             |
| `Ctrl+L`           | Go to the URL                        | Main window                  | `focusUrl`             |
| `Ctrl+Shift+F`     | Format the body                      | Body editor                  | `formatBody`           |
| `Ctrl+Space`       | Show completions                     | Code editors                 | `showCompletions`      |
| None               | New example                          | Main window                  | `newExample`           |
| None               | Open the example as a request        | Main window                  | `openExampleAsRequest` |
| None               | Git history                          | Main window                  | `gitHistory`           |
| None               | Copy as cURL                         | Main window                  | `copyAsCurl`           |
| None               | Copy as HTTPie                       | Main window                  | `copyAsHttpie`         |
| None               | Copy as fetch (JavaScript)           | Main window                  | `copyAsFetch`          |
| None               | Copy as Python requests              | Main window                  | `copyAsPython`         |
| None               | Fill in variables when copying       | Main window                  | `copyVariables`        |
| None               | Include secrets in the next copy     | Main window                  | `copySecrets`          |

## Tabs and history

| Keys                               | What they do      | Where       | Name in the file  |
|------------------------------------|-------------------|-------------|-------------------|
| `Ctrl+W`                           | Close tab         | Main window | `closeTab`        |
| `Ctrl+Tab` or `Ctrl+Page Down`     | Next tab          | Main window | `nextTab`         |
| `Ctrl+Shift+Tab` or `Ctrl+Page Up` | Previous tab      | Main window | `previousTab`     |
| `Ctrl+Shift+T`                     | Reopen closed tab | Main window | `reopenClosedTab` |
| `Alt+Left`                         | Back              | Main window | `goBack`          |
| `Alt+Right`                        | Forward           | Main window | `goForward`       |

## Collection tree

| Keys     | What they do         | Where   | Name in the file |
|----------|----------------------|---------|------------------|
| `F2`     | Rename               | Sidebar | `renameItem`     |
| `Ctrl+D` | Duplicate            | Sidebar | `duplicateItem`  |
| `Delete` | Delete               | Sidebar | `deleteItem`     |
| None     | Folder settings      | Sidebar | `folderSettings` |
| None     | Export folder        | Sidebar | `exportFolder`   |
| None     | Show in file manager | Sidebar | `revealItem`     |

## Response

| Keys         | What they do                    | Where       | Name in the file      |
|--------------|---------------------------------|-------------|-----------------------|
| `Ctrl+F`     | Find in the response            | Response    | `findInText`          |
| `Ctrl+Alt+1` | Show the response formatted     | Main window | `showPretty`          |
| `Ctrl+Alt+2` | Show the raw response           | Main window | `showRaw`             |
| `Ctrl+Alt+3` | Show the response headers       | Main window | `showResponseHeaders` |
| `Ctrl+Alt+4` | Show the test results           | Main window | `showTestResults`     |
| `Ctrl+Alt+5` | Show the timeline               | Main window | `showTimeline`        |
| `Ctrl+Alt+6` | Compare with the last send      | Main window | `compareWithLast`     |
| None         | Save the response as an example | Main window | `saveAsExample`       |

## Keys that stay the same

| Keys                       | What they do                                    | Where                  |
|----------------------------|-------------------------------------------------|------------------------|
| `Up` or `Down`             | Go to the request or folder above or below      | Sidebar                |
| `Shift+Up` or `Shift+Down` | Select several requests                         | Sidebar                |
| `Home` or `End`            | Go to the first or last one                     | Sidebar                |
| `Left`                     | Close the folder, or go to the one it is in     | Sidebar                |
| `Right`                    | Open the folder, or go into it                  | Sidebar                |
| `Enter` or `Space`         | Open or close the folder                        | Sidebar                |
| `F3`                       | Go to the next match                            | Response               |
| `Shift+F3`                 | Go to the previous match                        | Response               |
| `Esc`                      | Close the find bar                              | Response               |
| `Ctrl+C`                   | Copy the selected text                          | Response               |
| `Ctrl+A`                   | Select all the text                             | Response               |
| `Up` or `Down`             | Go to the result above or below                 | Collection run         |
| `Home` or `End`            | Go to the first or last result                  | Collection run         |
| `Up` or `Down`             | Go to the operation above or below              | API spec               |
| `Home` or `End`            | Go to the first or last operation               | API spec               |
| `Enter`                    | Open the operation's request                    | API spec               |
| `Space`                    | Tick or untick the change                       | API spec               |
| `Up` or `Down`             | Go to the request above or below                | Mock server            |
| `Home` or `End`            | Go to the first or last request                 | Mock server            |
| `Up` or `Down`             | Go to the result above or below                 | Requests sent together |
| `Shift+Up` or `Shift+Down` | Select several results                          | Requests sent together |
| `Home` or `End`            | Go to the first or last result                  | Requests sent together |
| `Enter`                    | Open or close the group                         | Requests sent together |
| `Up` or `Down`             | Go to the previous or next difference           | Comparing responses    |
| `Home` or `End`            | Go to the first or last difference              | Comparing responses    |
| `Up` or `Down`             | Go to the page above or below                   | Settings pages         |
| `Home` or `End`            | Go to the first or last page                    | Settings pages         |
| `J` or `K`                 | Go to the item below or above, as the arrows do | Menus                  |
| `Esc`                      | Close the settings                              | Settings               |
| `Esc`                      | Close the environments                          | Environments           |
| `Enter`                    | Press the button that has the focus             | Dialogs                |

<!-- end demo -->

<!-- End of the part written from Butter's code -->
