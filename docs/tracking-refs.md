# Tracking Refs for Registered Upstreams

When Git Many Manager fetches a registered upstream, it uses the effective refspecs in `remote.<name>.fetch` to select the corresponding tracking ref. It supports the default `+refs/heads/*:refs/remotes/origin/*` mapping and custom destinations. It matches full source ref names against exact sources or single-wildcard patterns. A matching negative refspec suppresses the tracking ref update.

## Mapping and Update Scope

- With no matching mapping, sync continues using `FETCH_HEAD`. The tracking ref and ahead/behind display for that upstream then follow the user's Git configuration. Git Many Manager matches the full ref name, as Git does during upstream lookup. An abbreviated source such as `main:refs/remotes/custom/main` leaves `refs/heads/main` unmapped by that refspec.
- An abbreviated negative source such as `^main` leaves `refs/heads/main` eligible for mapping. Git interprets the empty source in `:refs/cache/head` as the remote `HEAD`. Git Many Manager uses only refspecs whose source matches the registered full upstream ref name.
- Git Many Manager returns an error before transfer if the upstream maps to multiple destinations or a refspec is malformed. Destinations under `refs/heads/` or `refs/tags/` and symbolic tracking refs also cause errors.
- Fetch retrieves the registered upstream and verifies the commit OID in `FETCH_HEAD`. It updates only the corresponding tracking ref to that OID. Other tracking refs, tags, and local branches stay unchanged.
- After a fast-forward, the tracking ref points to the fetched upstream OID. Git reports ahead/behind counts of `0 0` when the local branch points to the same OID.
- After a successful push, Git Many Manager updates the selected tracking ref to the pushed commit OID. It uses the registered remote's push URL and applies the same remote checks. To control Git's automatic tracking updates, it sets a temporary remote name with no fetch mapping for that Git process and passes through the registered remote's `receivepack`, `proxy`, and `proxyAuthMethod` settings. The repository's remote configuration stays unchanged.
- Git runs the `pre-push` hook and honors its rejection. The first argument is the temporary remote name (`gmm-push-…`); the second is the registered push URL. Hooks that distinguish remotes should account for the temporary name and use the push URL to identify the remote.

## Remote History Changes and Concurrent Updates

Git Many Manager updates the tracking ref when the new OID is a fast-forward from the current tracking OID. A rewritten upstream requires `+` on the matching fetch refspec; otherwise, the update returns an error. Duplicate mappings to the same destination count as one mapping, and every duplicate must carry `+` to allow the rewritten history. An upstream with no mapping continues to use `FETCH_HEAD` for sync and conflict resolution.

Before writing the ref, Git Many Manager checks the OID and mapping again against the values observed before transfer. It writes the ref with compare-and-swap and returns an error if the observed OID or mapping changed during transfer. The pre-transfer and post-transfer checks reject symbolic refs. If a ref changes to a symbolic ref with the same OID after the final check, Git's OID-based compare-and-swap can replace it with a direct ref. The `--no-deref` option preserves the branch OID at the symbolic ref's target.

Local sync proceeds only after a successful fetch. If the remote push succeeds and the local tracking update fails, the diagnostic reports both outcomes. Check the refspec and current ref value, then run sync again.

The checks for the `FETCH_HEAD` commit and for remote availability of submodule commits also apply.
