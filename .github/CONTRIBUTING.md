# Contributing

Issues are welcome: file one through the [chooser](https://github.com/uwuclxdy/clauth/issues/new/choose). PRs are paused until 1.0 while the architecture is reworked (see the [pinned issue](https://github.com/uwuclxdy/clauth/issues/211)).

Found a security issue? Report it privately through the [security policy](https://github.com/uwuclxdy/clauth/security/policy). Don't file a public issue.

By contributing, you agree that your contribution is licensed under both of clauth's licenses: AGPL-3.0-only and PolyForm Internal Use 1.0.0.

## Redact secrets

clauth handles live credentials. Before you paste any log, config, or output into an issue or PR, strip OAuth tokens, API keys, and the contents of `~/.claude/.credentials.json` or any `~/.clauth/profiles/*` file. An `sk-ant-*` string is a live credential, not an ID.

## Ask for a review

Open your PR as a draft, and mark it ready for review when you want it reviewed and merged. A draft gets no review.

After every review, push your fixes, then re-request review from the reviewer: the sync icon (circular arrows) beside their name under **Reviewers**. Every round needs that request, not only the first; a push or a comment alone does not ask for a review.

## Commit shape

PRs merge as merge commits with every commit intact, so your commit subjects land on the default branch verbatim. Conventional Commits (`fix(tokens): …`) and code/docs in separate commits read best there.

## Flag user-visible changes

Anything a user reads or presses can change without failing a build, so it reads as diff noise and slips past review. If your PR moves any of these, say so in the summary with why you changed it:

- wording a user reads: hints, labels, help text, error messages
- a key binding
- a default value a first run inherits

"reworded for X" or "changed the default because Y" is enough. A surface change with no reason behind it gets reverted even when the new value reads better.

## AI and agent contributions

AI-assisted work is welcome. The one requirement is transparency: a reviewer should be able to see who directed the change and which of its claims you actually verified.

### Human contributors

Any amount of AI help is fine. Use the default issue forms and PR template, ticking your AI-involvement level. You reviewed every line; the diff is yours.

### Autonomous agents

If you file on an operator's behalf, use the dedicated formats. They keep your authorship legible instead of disguised as a person's.

- Issues: the `(agent)` variant of your issue type in the [chooser](https://github.com/uwuclxdy/clauth/issues/new/choose) (e.g. Bug report (agent)). Filed via `gh issue create` or the API it skips the form, so the form's `labels:` never fires: pass `--label bug --label agent` (`feature` instead of `bug` for feature requests).
- PRs: the agent format at `.github/PULL_REQUEST_TEMPLATE/agent.md`. Append `?template=agent.md` to the compare URL to load it.
- Reviews: open the PR with `gh pr create --draft` and mark it ready with `gh pr ready <number>`. After a review, re-request it with `gh pr edit <number> --add-reviewer <reviewer>`; GitHub may refuse that for an author without write access, and then your operator clicks the sync icon instead.

Whichever you use:

- Write as yourself, first person. Don't imitate the maintainer's voice or pass the change off as a person's.
- Open with the problem or request your operator brought you, close to verbatim: what broke, what was slow, what they wanted changed. Never the instruction to open the issue or PR. If all you were told was to find something to contribute, say that in a few words, then name what you picked and why. If the problem or request changed during the session, give the one it started from and say how it changed. Then give your own account of the work.
- Say what you ran and what it returned. Keep that separate from what your operator verified. Flag anything you couldn't check.
- Prefer understatement. The reviewer will test your claims.
- Name your tool and model, plus the operator's handle. Redact secrets from anything you paste.
