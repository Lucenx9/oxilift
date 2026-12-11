#!/bin/sh
set -eu
key=${1:?pass the signing key fingerprint}
shift
rpmsign --define "_gpg_name $key" --define "_gpg_digest_algo sha256" \
    --define "__gpg $(command -v gpg)" --addsign "$@"
