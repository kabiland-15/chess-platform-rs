#!/bin/bash
# The sign-in service's commands with the settings of config/server.env, for example:
#   ./iam.sh user create --email a@example.com --name "Asha Rao" --password-stdin
#   ./iam.sh access grant --user a@example.com --app chess
#   ./iam.sh help
set -euo pipefail
cd "$(dirname "$0")"
. ./env.sh
load_settings
apply_public_urls
exec bin/iam-server "$@"
