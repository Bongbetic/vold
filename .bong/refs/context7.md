# Context7 lookups

## When to look up

- Before you design or code against an external library, SDK or framework.
- Only when `context7.enabled` is `true` in `.bong/config.json`.

## Commands

```
npx ctx7@latest library "<LibraryName>" "<specific topic>"
npx ctx7@latest docs "/<org>/<project>" "<specific question>"
```

- If you do not know the `/<org>/<project>` ID, run `library` first, then `docs` with that ID.
- The command prefix is `context7.cmd` in `.bong/config.json` (default `npx ctx7@latest`). Use it in place of `npx ctx7@latest` in both lines above.

## Limits

- At most 3 lookups per question. Each command run is one lookup.
- Never put secrets, credentials or proprietary code in a query.
- Run the commands outside network-restricted sandboxes.

## Version

- Before you look up, read the library version from the project's manifest or lockfile. For a new dependency, use the version you will install.
- Cite that version in your notes, with the source you verified against.

## Fallback

Use the fallback when Context7 is disabled, a command fails, or its quota is used up:

1. Read the installed source or type definitions of the library.
2. If they do not answer the question, read the official docs.
3. In your notes, write that you used the fallback and name what you read.
