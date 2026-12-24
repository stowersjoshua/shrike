# Agents come in through the open application

**Decision.** Shrike is a local MCP server. Programs such as Claude Code start `shrike mcp`, which passes lines
between its standard input and output and a Unix socket. The window that is open answers, from the same
`model::Backend` as every view.

- **A crate `mcp` without GTK** has the protocol, the tools and the rules. It knows the backend only through
  `model`. It may use tokio, because one connection has many questions open at once, each with a time limit and
  a way to be called off, and because the window must never wait for it.
- **Nobody comes in without a key.** The preferences make one for each agent and show it once. Only its hash is
  kept, in the local data of the account, so signing out ends the access of all agents. If the list cannot be
  read, nobody has access.
- **What an agent may do is decided here, with every call.** What it may see: all folders or some, all tasks or
  those of the user, and separately descriptions, comments, files and custom fields. What it may change: each of
  thirteen kinds of change is off, asks first, or is allowed, everywhere or in some folders, and not more often
  than a limit for each hour. What is hidden is not mentioned, but the agent is told that there are limits.
- **The question is asked in Shrike,** never through the agent's program, which could answer it by itself. No
  answer, a closed window and a call that was given up all mean no. An agent that waits longer than 45 seconds
  gets a number and can ask later, because many programs give up after a minute and would then try again.
- **An agent's edit is an edit like any other:** one call is one batch, checked by the same rules, on disk before
  the answer, and sent by the same engine. It is not in the history of Ctrl+Z, which takes back what the user
  did. The preferences list the changes of agents, each with a way to take it back.
- **To replace a description, one must have read it.** The agent names the version it has seen. Without that, it
  would replace what a colleague has written in the meantime, and nobody would be asked.
- **Mentions are a kind of change of their own,** because they notify people and cannot be taken back.
- **Texts from Wrike are data.** The agent is told so, because a comment can hold instructions meant for it.
- **Both generations of the protocol work:** the one of July 2026, in which each request stands for itself, and
  the older ones that begin with `initialize`. Half of the programs still use those.

**Why.** Wrike's own MCP server asks the network for everything, a page at a time, and leaves out much of what
is here already. The application has the only connection that may write, so a second process with the database
open would need its own locks and its own engine. Through the window, the user sees changes at once.

**Not chosen.** A port on the local network interface: any program, and any web page with a trick, could
knock there. A server without a window: it would sync unseen, and nobody could be asked. SQL as a tool: it
could not be limited to what an agent may see. The SDK for Rust: we need five messages, and it brings far more.

**Limits.** Another program of the same user can read the key from the agent's settings, as it can read the
database. The rules hold back an agent that errs, not a hostile program.

**Enforced by** the tests of the capability `agents`, and by `cargo xtask check`, which keeps GTK, the network
client and SQL out of `mcp`.
