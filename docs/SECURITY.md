# Security

This is a fork of [Nock](https://github.com/Akhilesh-Varute/Nock) with a radio tab and a Claude usage display. It runs on your own Windows PC, with no server and no accounts. This page covers the parts the fork added.

## Reporting a problem

Use **Report a vulnerability** on this repository's [Security page](https://github.com/Haphazard666/nock/security). Please don't include a real session key. For the original app, report to the upstream project.

## What we protect

| What | Why it matters |
|---|---|
| The claude.ai session key and Claude Code's sign-in | Either one gives access to a Claude account |
| The PC itself | Nock runs PowerShell, so text from outside must never become a command |
| The private calendar link, clipboard and to-do list | Personal, and kept in `%APPDATA%\Nock` |
| The installed build | Installing upstream's version over it removes the fork's features |

## From whom, and what stops them

| Risk | Answer |
|---|---|
| A search word or station name that contains a command | Search text is encoded and checked before it reaches a script. Text from outside is never pasted in raw |
| Another browser extension posing as ours | Nock accepts one fixed extension ID, one message of 4 KB at most, and only a value shaped like a session key |
| Another Windows user, or a copied disk | The session key is encrypted for your Windows user (DPAPI) |
| The key showing up somewhere | It is never logged, never on a command line and never in a reply. It goes only to claude.ai |
| Tracking | The radio directory is contacted only when you use the radio |

## Rules when changing code

This repository is public, history included.

1. Never commit anything from `%APPDATA%\Nock`, a session key, a calendar link, logs or recordings.
2. Any outside text that goes near PowerShell is encoded or quoted by the existing helpers, with a hostile-input test.
3. Keys never go in logs, command lines, config, error messages or test files.
4. The extension keeps its three permissions and claude.ai as its only site.
5. No listening ports. The browser starts Nock when it has something to say.
6. The update check only tells you about upstream versions. It never downloads or installs one.

## Limits we accept

- A program already running as your Windows user can reach what Nock can reach, the session key included. DPAPI does not stop that.
- Radio streams come from strangers. Windows' own media player handles them.
- Pinned clipboard items and the calendar link are stored as plain text, as in upstream Nock.

## Not worth extra work

- Encrypting settings, scores or station lists.
- Protecting the usage numbers. They are not secret.
- Defending against someone sitting at the unlocked PC.
