# Working with an agent

## Sending messages

Type in the message box at the bottom of a thread and press **Enter** to send.
**Shift+Enter** starts a new line. **⌘L** puts the cursor in the message box from
anywhere.

- **↑** in an empty message box brings back the messages you sent earlier, newest
  first. **↓** goes forward again.
- What you type is kept per thread. Switching threads doesn't lose a draft.
- While the agent is working, the send button turns into **Queue**. Your message
  waits and is sent when the turn ends. Queued messages are shown above the
  message box. You can remove them, or press **Send now** to deliver one into the
  running turn (Claude Code, Codex, Elyra and Pi).
- **Stop** (or **⌃C** in the message box) interrupts the agent.

## Quitting while agents work

Agents run inside Elyra Workspace, so they stop when it quits. ⌘Q asks first
when an agent is working:

- **Quit when they finish**: the window is hidden and Elyra Workspace quits by
  itself once no agent is working. If one needs your input meanwhile, you get a
  notification; coming back to the window calls the quit off. No new Félagi
  tasks or automation runs start while it waits (missed runs are caught up at
  the next launch).
- **Quit now** stops them.

Closing the window keeps the agents working; click Elyra Workspace in the Dock
to bring it back. ⌘Q quits.

If Elyra quit while a turn was running (or crashed), the thread shows *The last
turn was interrupted when the app quit* with **Resume** and **Dismiss**, and at
launch a notification offers to continue every interrupted turn at once.

## While you were away

Back at the window after ten minutes or more, a summary shows what the threads
did meanwhile: what needs you (an approval, a question, a proposed rule or
automation), what failed (the turn, the checks, a journey), what finished, and
what is still working, each with a line about it and what it cost. Click a row to
open the thread. **While you were away…** in the command palette shows it again.

## On your phone

Turn on **Settings → General → Phone** to get a push through
[ntfy](https://ntfy.sh) when a thread needs you or finishes while Elyra
Workspace isn't the active app, for every thread, also those an automation or
Félagi started. Install the ntfy app and subscribe to the topic shown there;
**Send a test push** checks it.

- An approval has **Allow**, **Always** and **Deny** buttons; a yes/no question
  **Yes** and **No**; a question with up to three options a button each. The
  answer goes straight to the agent.
- To answer in your own words, publish to the topic followed by `-reply` (in the
  ntfy app: subscribe to it too, and publish there). The text answers the open
  question, or goes to the last thread as a message.
- Pushes and answers go through the ntfy server, so the Mac needs no incoming
  connection. They pass through that server, though: use your own for privacy.
  Anyone who knows the topic can read the pushes and answer them, so keep it
  private (it's a long random name).

## Attachments

- **Images**: paste them (⌘V), drop them on the window, or use the paperclip
  button. They are sent to the agent with your message. Supported: PNG, JPEG, GIF
  and WebP.
- **Other files** dropped or picked are added as `@path` mentions, so the agent
  reads them itself.
- **Long pasted text** (over 4,000 characters or 60 lines) becomes a *Pasted
  text* chip instead of filling the message box. It is sent with the message.

Remove an attachment with the **×** on its chip.

## @ mentions

Type **@** to get a list of the files and folders in the project. Choose one with
↑/↓ and Enter or Tab, and the path is inserted. The list respects `.gitignore`
and matches loosely: `@thrview` finds `src/thread_view.rs`.

With Claude Code, the list also shows its subagents as `@agent-<name>`, for
example `@agent-Explore`, to ask for a specific subagent.

## / commands

Type **/** at the start of the message to see the commands:

| Command | What it does |
| --- | --- |
| `/clear` | Start a fresh conversation in this thread (the agent forgets the earlier messages) |
| `/compact` | Ask the agent to summarize the conversation to free up context |
| `/rename <title>` | Rename the thread |
| `/plan` | Switch to *Plan only* |
| `/default` | Switch back to *Ask for approval* |
| `/status` | Show the model, context use and cost |

The agent's own commands are listed after these. For Claude Code that includes
your custom commands and skills. Choosing one inserts it, and you can add
arguments before sending.

## Agent, model, effort and permissions

The row below the message box controls the thread:

- **Agent**: Claude Code, Codex, Elyra, Pi, Gemini CLI, Cursor Agent, OpenCode or your
  custom agent. You can change it only before the first message. To switch later,
  use *Continue with* ([Projects and threads](projects-and-threads.md#handoff-to-another-provider)).
  Agents you switched off in Settings are not listed.
- **Model**: the models the agent offers. Elyra learns the list from the agent
  after its first start and remembers it. At the bottom of the menu, **Star this
  model** saves the agent and model as a *preset*. Starred presets are listed at
  the top of the menu for every thread. Before the first message, picking one also
  switches the agent.
- **Account**: only shown when you set up accounts for the agent in Settings.
  Like the agent, it can be chosen only before the first message.
- **Effort**: how hard the model thinks (Claude Code: low to max; Codex: minimal
  to extra high; Elyra and Pi: off to extra high). Not every agent supports it.
- **Permission mode**:

| Mode | The agent… |
| --- | --- |
| Ask for approval | asks before editing files or running commands |
| Accept edits | edits files freely, asks before anything else |
| Plan only | reads and plans, but changes nothing |
| Full access | does everything without asking |

  Elyra and Pi don't ask for approvals; they run tools directly.
- **Local / New worktree**: where the thread works (see [Git](git-and-review.md#worktrees)).
- **Debug** (bug icon): reproduce-first mode. The agent is told to write a failing
  test or a minimal reproduction first, explain the root cause, make the smallest
  fix and show the reproduction passing. The button turns yellow while it's on.
  The change applies from the next message.
- **Context meter**: how full the model's context window is, with the cost so far
  when the agent reports it. Click it to see
  [what fills the context](context-and-goals.md#in-the-context). When it's nearly
  full, use `/compact`.

New threads start with the agent, model, effort and permission mode you used last.

## What the agent shows

- **Text** streams in as Markdown. Its reasoning is shown in collapsible blocks
  when the agent shares it.
- **Tool calls** appear as rows: a command, a file read, a search, and so on. Click
  one to see its input and output. Edits show a diff of the change, and new files
  show their content. Running commands show their output live.
- **Task lists** the agent keeps appear as a card with progress. The latest one
  is shown in full.
- **Subagents**: work the agent hands to a subagent is grouped under one card with
  its own tool calls.
- After every turn, a line shows how long it took and what it cost.

## Approvals and questions

When the agent needs permission, an approval card shows what it wants to do:

- **Allow**: this time
- **Allow for session**: this kind of action for the rest of the session
- **Deny**

The thread is marked *needs approval* in the sidebar, and you get a notification
if you're elsewhere.

When the agent asks a question, it appears as a form. Pick an option, or several
if the question allows it, or type your own answer under *Other*. Then press
**Submit**, or **Dismiss** to not answer. Yes/no questions get **Yes** and **No**
buttons.

## Plans

In *Plan only* mode, Claude Code presents its plan as a card:

- **Approve, accept edits**: carry out the plan; edits don't need approval
- **Approve, ask for edits**: carry out the plan, asking before each edit
- **Keep planning**: stay in plan mode and keep refining
- **Cross-examine ▾**: have another agent check the plan first (below)

### Cross-examine a plan

The cheapest time to disagree is before any code is written. **Cross-examine ▾**
on a plan waiting for approval picks another agent (Codex against Claude Code,
say), which gets the request, the plan and what Elyra knows about the names in
them (where they are defined, which instructions last changed those files, as
in [warm start](context-and-goals.md#warm-start-experiment)). It works in a
read-only side chat, *Cross-examination · Codex*, and is asked for concrete
objections only, checked in the code: callers of what the plan changes that it
misses, cases it doesn't handle, code it should reuse, a clearly simpler way.

Its answer comes back under the plan as **Codex objects to the plan**, one point
each with the evidence and what to do instead (or *found nothing to change*):

- **Take it** or **Keep the plan** on each point.
- **Revise the plan** sends the planning agent back with the points you took
  (and those you didn't, so it leaves them). Claude Code gets them with the
  refusal of the plan; other agents get them as the next message. It then
  presents a revised plan, which you approve as usual.
- **Open the chat** shows the whole cross-examination, where you can ask more.

You can also approve the plan without waiting. **Settings → After each turn →
Cross-examine every plan with** picks an agent that cross-examines every plan as
it is presented (not plans by the same agent).

### Hold to the plan

With **Settings → After each turn → Hold turns to the approved plan**, an
approved plan also fences in what its message may change. After each of the
message's turns (its automatic fixes too), Elyra compares the files changed
since the message with those the plan names. Files the plan doesn't cover
appear on an **Outside the plan** card, and the checks wait for you:

- **Put back** puts them back as they were before the message. The agent hears
  of it with its next message: keep to the plan, and ask before changing one of
  them again.
- **Allow** keeps the changes; those files count as part of the plan from then
  on.
- **Stop** ends the turn without either.

A plan covers a file it names (by its path, its path from the thread's folder,
or its name alone), every file in a folder it names, the lock file next to a
manifest it covers (`Cargo.lock` with `Cargo.toml`, `package-lock.json` with
`package.json`, …) and tests named after a file it names
(`tests/Unit/CartTotalTest.php` with `CartTotal.php`). A plan that names no files
fences nothing, and Elyra's own `.elyra/` files are never fenced. The fence holds
until your next message of your own.

## Message actions

Hover over a message to see its actions:

- **Copy** the text.
- **Edit and resend** (your messages): puts the text back in the message box.
- **Restore files to before this message** (your messages): puts every file in
  the thread's folder back to how it was before that message was sent. Edits made
  since are undone, and files created since are deleted. The conversation and Git
  commits are not changed. Elyra asks you to confirm first.
- **Pin**: keeps the message in the Context tab ([Context](context-and-goals.md)).

Long messages are folded. Click **Show more** to expand them.

## Find in thread

**⌘F** in the message box opens a search bar for the conversation. It shows the
number of matches and jumps between them: **Enter** for the next match,
**Shift+Enter** for the previous one. **Escape** closes the bar.

## Checkpoints

Before every turn, Elyra saves a snapshot of the thread's folder, as long as it is
a Git repository, and another when the turn ends. Snapshots are stored as hidden
Git references and don't touch your branch, index or stash. They make **Restore
files** and **Undo this instruction** possible and let the Changes tab show what
one turn changed ([Git](git-and-review.md#scopes)). Deleting a thread deletes its
snapshots.

### Undo an instruction

**Restore files** takes the whole folder back to before a message, and with it
everything that came after. **Undo this instruction** (the arrow next to it on
your message) takes back only what that message changed:

- What its turn and the automatic fixes after it changed in the folder is
  undone: edits go, files it created are removed, files it deleted come back.
- What came after it stays, also in the same files, as long as the changes don't
  touch the same lines.
- A file that changed again since in ways that don't merge is left as it is. The
  card lists it, and **Ask the agent to finish** has the agent take the message's
  part out of it.
- **Put it back** brings the undone changes back, keeping what changed since.

For turns from before 1.10, whose end wasn't saved, the undo goes up to the
next message in the folder, so hand edits made in between are undone as well.
Agents can take back an instruction with the gateway's `undo_instruction` tool.

When [Elyra Grove](context-and-goals.md#grove) runs the project as an app, the
checkpoint also takes a snapshot of the app's **database**: a copy of a SQLite
file, or a `grove db snapshot` of MySQL, PostgreSQL or ElyraSQL, found from the
app's `.env`. **Restore files** then puts the database back too, so data and
migrations the agent changed are undone with the code. The latest 10 database
snapshots per thread are kept; turn this off in **Settings → Agents & MCP →
Grove → Database in checkpoints**. After each turn the database is also
compared with its snapshot, and what the turn changed in it is shown
([What a turn did to the database](context-and-goals.md#what-a-turn-did-to-the-database)).
