# oncebitten

Tell your coding agent "never use X, use Y" once. oncebitten turns the sentence into a tested rule and shows it to you. When you say yes, the next violation is caught in the agent and refused at `git push`.

```sh
npm install --global oncebitten
oncebitten setup
```

Run `setup` inside your repository. It shows its plan and asks once before it writes.

- Cursor and Copilot give oncebitten no way to prompt the agent for a rule: there, add "use `oncebitten draft`" to your sentence.
- Cursor and opencode do not report an edit to the agent: there, the push is the check for code rules.

To stop using it, run `oncebitten setup --remove` in each repository, then `npm rm -g oncebitten`, then delete the cache folder: `~/.cache/oncebitten` (Windows: `%LOCALAPPDATA%\oncebitten\cache`). Until you delete it, the hooks that `setup` wrote keep running the binary in it. If you removed the package first, run `npx oncebitten setup --remove`. See [Uninstall](https://oncebitten.dev/docs/install/#uninstall).

This package is a launcher. On first run it downloads the release binaries for your platform from the
GitHub Release, verifies their SHA-256, caches them and runs them. Nothing runs at install time, so
`--ignore-scripts` works; the first run needs network access.

- `ONCEBITTEN_RELEASE_URL`: releases base URL (default: `https://github.com/bcmyguest/oncebitten/releases`).
- `ONCEBITTEN_CACHE_DIR`: cache directory (default: `$XDG_CACHE_HOME/oncebitten` or `~/.cache/oncebitten`; `%LOCALAPPDATA%\oncebitten\cache` on Windows).

Website: https://oncebitten.dev/ · Docs: https://oncebitten.dev/docs/ · Source: https://github.com/bcmyguest/oncebitten
