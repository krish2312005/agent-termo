# Agit Git and Version Management

Agit records Agent-Termo work in Git while keeping the developer's configured Git identity as the primary commit author.

## Commit attribution

Agit-generated main-agent commits, sub-agent commits, and merge commits include a GitHub `Co-authored-by` trailer for Agent-Termo. The commit author remains the identity from your repository or global Git configuration.

For example:

```text
[MAIN] Implement account settings

Co-authored-by: Agent-Termo <123456+agent-termo@users.noreply.github.com>
```

Set the co-author name and email in your project `.env`:

```env
AGENT_TERMO_COAUTHOR_NAME=Agent-Termo
AGENT_TERMO_COAUTHOR_EMAIL=123456+agent-termo@users.noreply.github.com
```

The email above is an example format only. Replace it with the exact email shown in the Agent-Termo GitHub account's **Settings → Emails** page. GitHub links co-author attribution to an account only when the trailer email is associated with that account. Without a matching account email, the trailer remains commit text and may not show a linked profile or avatar.

## Display the Agent-Termo logo on GitHub

GitHub gets the co-author avatar from the linked GitHub account's profile picture. A commit trailer cannot embed or select an arbitrary avatar image.

The Agent-Termo mark is maintained in the documentation repository:

- [Agent-Termo mark (SVG)](https://github.com/krish2312005/agent-termo-documentation/blob/main/public/agent-termo-mark.svg)

To use it as the co-author avatar:

1. Sign in to the dedicated GitHub account used for Agent-Termo co-authorship (create that account first if one does not exist).
2. Convert the SVG mark to a square PNG, JPG, or GIF that is under 1 MB and below 3000 × 3000 pixels, then upload it under [GitHub profile settings](https://github.com/settings/profile).
3. Copy that account's exact verified no-reply email from **Settings → Emails** into `AGENT_TERMO_COAUTHOR_EMAIL`.
4. Restart Agent-Termo so it picks up the updated environment, then create and push a new coding task.

GitHub will use the profile avatar for future co-authored commits. Existing commits are not rewritten, so this setting does not retroactively add co-author attribution to earlier history.

## Git author configuration

Agit does not replace `user.name` or `user.email` when it creates commits. Configure your own Git identity if it is not already set:

```bash
git config --global user.name "Your Name"
git config --global user.email "your-github-associated-email@example.com"
```

A repository-local Git identity overrides the global one. Use an email associated with your own GitHub account if you want GitHub to link your primary author identity.
