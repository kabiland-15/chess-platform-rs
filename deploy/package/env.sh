# Read by start.sh and iam.sh: loads config/server.env and works out what follows from the two public addresses.
if [ ! -f config/server.env ]; then
  echo "Copy config/server.env.example to config/server.env and fill it in first."
  exit 1
fi

RUN=all
load_settings() {
  set -a
  . config/server.env
  set +a
}

# Applied last, so that the addresses in server.env win over anything a generated file still says.
apply_public_urls() {
  if [ -n "${IAM_PUBLIC_URL:-}" ]; then
    IAM_PUBLIC_URL="${IAM_PUBLIC_URL%/}"
    export IAM_ISSUER="$IAM_PUBLIC_URL" CHESS_IAM_ISSUER="$IAM_PUBLIC_URL"
    case "$IAM_PUBLIC_URL" in https://*) export IAM_PUBLIC_FACING=true ;; esac
  fi
  if [ -n "${CHESS_PUBLIC_URL:-}" ]; then
    CHESS_PUBLIC_URL="${CHESS_PUBLIC_URL%/}"
    export CHESS_CORS_ORIGINS="$CHESS_PUBLIC_URL"
    case "$CHESS_PUBLIC_URL" in https://*) export CHESS_PUBLIC_FACING=true ;; esac
  fi
  export IAM_LOG_DIR="${IAM_LOG_DIR:-logs}" CHESS_LOG_DIR="${CHESS_LOG_DIR:-logs}"
  export IAM_MAIL_LOG_FILE="${IAM_MAIL_LOG_FILE:-logs/iam-mail-dev.log}"
}

# nginx settings with your two names filled in, from the templates in deploy/.
write_nginx() {
  [ -n "${IAM_PUBLIC_URL:-}${CHESS_PUBLIC_URL:-}" ] || return 0
  mkdir -p config/nginx
  local host
  if [ -n "${IAM_PUBLIC_URL:-}" ] && [ -f deploy/iam-nginx.conf ]; then
    host="${IAM_PUBLIC_URL#*://}"
    sed "s/login\.example\.com/${host%%[:/]*}/g" deploy/iam-nginx.conf > config/nginx/iam.conf
  fi
  if [ -n "${CHESS_PUBLIC_URL:-}" ] && [ -f deploy/nginx.conf ]; then
    host="${CHESS_PUBLIC_URL#*://}"
    sed "s/chess\.example\.com/${host%%[:/]*}/g" deploy/nginx.conf > config/nginx/chess.conf
  fi
}
