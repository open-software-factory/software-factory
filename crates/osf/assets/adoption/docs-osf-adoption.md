# osf adoption

This file is maintained by `osf adopt`. Text outside the marked section
belongs to this repository. A later `osf adopt` leaves that text alone.

<!-- osf:hooks:start version={{VERSION}} ref={{FACTORY_REF}} -->
## Local git hooks

The factory keeps its git hooks outside the repository. A clone therefore
carries no hook that a pull request could change. Run the installer once on
each machine that checks out this repository:

```sh
scripts/install-osf-hooks.sh
```

The installer runs `osf hooks install` and then `osf hooks install --check`.
Each failure prints a message and exits non-zero. The command writes osf's
own hook scripts and points `core.hooksPath` at them. The hook scripts call `osf`,
so `osf` must be on `PATH`. `osf doctor` reports a repository whose hooks
are not installed.

A container image that supplies its own hooks needs no installer. Run the
installer once on every other machine that checks out this repository.
<!-- osf:hooks:end -->
