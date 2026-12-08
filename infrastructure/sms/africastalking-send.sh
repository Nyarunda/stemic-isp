#!/bin/sh
# SMS sender for Stemic ISP using Africa's Talking.
#
#   africastalking-send.sh --to +2547XXXXXXXX [--sender NAME]   (message on stdin)
#
# The API runs this program only when SMS_ENABLED=true, with an empty
# environment, so credentials come from a root-owned file that only the
# service account can read:
#
#   /etc/stemic/sms.conf   (mode 0600, owner = the API's service user)
#     AT_USERNAME=your-africastalking-username
#     AT_API_KEY=your-api-key
#
# The API key is passed to curl through a private temporary file, never on
# the command line, so it does not show up in the process list. Exit status
# is 0 only when the provider accepted the message.
set -eu
umask 077

CONF="${STEMIC_SMS_CONF:-/etc/stemic/sms.conf}"
TO=""
SENDER=""
STDIN_CREDS=0
while [ $# -gt 0 ]; do
    case "$1" in
        --to) TO="${2:-}"; shift 2 ;;
        --sender) SENDER="${2:-}"; shift 2 ;;
        --stdin-credentials) STDIN_CREDS=1; shift ;;
        *) echo "unknown argument" >&2; exit 64 ;;
    esac
done
case "$TO" in
    +[1-9]*) ;;
    *) echo "invalid recipient" >&2; exit 64 ;;
esac

AT_USERNAME=""
AT_API_KEY=""
if [ "$STDIN_CREDS" = 1 ]; then
    # An ISP's own account: two KEY=value lines and a blank line, then the message.
    IFS= read -r line1 || exit 64
    IFS= read -r line2 || exit 64
    IFS= read -r blank || exit 64
    [ -z "$blank" ] || exit 64
    case "$line1" in AT_USERNAME=*) AT_USERNAME="${line1#AT_USERNAME=}" ;; *) exit 64 ;; esac
    case "$line2" in AT_API_KEY=*) AT_API_KEY="${line2#AT_API_KEY=}" ;; *) exit 64 ;; esac
else
    # shellcheck disable=SC1090
    . "$CONF"
fi
[ -n "$AT_USERNAME" ] && [ -n "$AT_API_KEY" ] || { echo "sms.conf is incomplete" >&2; exit 78; }

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
cat > "$WORK/message"
printf 'apiKey: %s\nAccept: application/json\n' "$AT_API_KEY" > "$WORK/headers"

set -- --silent --show-error --max-time 20 \
    --header "@$WORK/headers" \
    --data-urlencode "username=$AT_USERNAME" \
    --data-urlencode "to=$TO" \
    --data-urlencode "message@$WORK/message"
if [ -n "$SENDER" ]; then
    set -- "$@" --data-urlencode "from=$SENDER"
fi

BASE="${AT_BASE_URL:-https://api.africastalking.com}"
curl "$@" "$BASE/version1/messaging" > "$WORK/response" || { echo "request failed" >&2; exit 75; }
# Recipient status "Success" means the provider accepted it for delivery.
grep -q '"status" *: *"Success"' "$WORK/response" || { echo "provider did not accept the message" >&2; exit 75; }
