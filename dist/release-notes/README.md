# Release notes

One file a release, `<version>.md` (`0.1.3.md`): the text of its GitHub release. `release.yml`
titles the release `TMR <version>`, publishes this file as its notes, and adds GitHub's "Full
Changelog" link after it, so the file has none.

**Write it with the version bump, in the same commit, before the tag.** The build-tool check
(`python -B -m unittest discover -s tools -p test_build_tools.py`, in `tools/ci_local.py --quick`
and every CI run) fails while the workspace's version has no file here, and `release.yml` refuses a
tag without one before it builds anything.

What goes in it:

- Short, for users: `## New`, `## Changed` and `## Fixed`, as needed. What a user sees or types
  (a setting, a test, a window change), not the commit history. A change that breaks a setting or
  a file says **Breaking:** and what to use instead.
- Figures say which machine they come from (a CPU and memory speed, or "the dev VM").
- Check each claim against the code being tagged.
- The repo is public: short host names and equipment are fine; no full host names, addresses,
  account names or IDs.

0.1.0 has none (its release page has only the changelog link). 0.1.1's and 0.1.2's are copies of
what their release pages carry, 0.1.2's written after its release (2026-11-29).
