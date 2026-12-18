#!/bin/sh
# Managed by `osf adopt`. Text outside the osf:hooks markers belongs to this
# repository and is never overwritten.
# osf:hooks:start version={{VERSION}} ref={{FACTORY_REF}}
set -eu

if ! command -v osf >/dev/null 2>&1; then
    echo "install-osf-hooks.sh: osf is not on PATH; install osf first" >&2
    exit 1
fi

if ! osf hooks install; then
    echo "install-osf-hooks.sh: osf hooks install failed" >&2
    exit 1
fi

if ! osf hooks install --check; then
    echo "install-osf-hooks.sh: osf hooks install --check failed" >&2
    exit 1
fi
# osf:hooks:end
