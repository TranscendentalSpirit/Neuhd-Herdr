#!/usr/bin/env bash
# Claude Code status-line command for the herdr footer quota widget.
#
# Reads the status-line JSON on stdin, merges the rate-limit fields it carries into
# $HERDR_QUOTA_FILE (default ~/.cache/herdr/quota.json, never XDG_CACHE_HOME), then prints a short status line.
#
#   rate_limits.five_hour.used_percentage / .resets_at   -> five_hour.pct / .resets_at
#   rate_limits.seven_day.used_percentage / .resets_at   -> seven_day.pct / .resets_at
#
# Merge rules: the last known value per window is kept, and only fields present in this
# invocation are overwritten. `updated_at` (epoch seconds) moves only when a field was
# written, so herdr can tell stale data from fresh. Writes are atomic (tmp file + mv).
#
# Install: copy to ~/.claude/herdr-quota.sh, chmod +x, and set
#   "statusLine": {"type": "command", "command": "~/.claude/herdr-quota.sh"}
# in ~/.claude/settings.json. Requires bash and jq.

set -u

# XDG_CACHE_HOME is ignored on purpose: herdr sets it per instance, so writer and reader would disagree.
quota_file="${HERDR_QUOTA_FILE:-$HOME/.cache/herdr/quota.json}"
input="$(cat)"

if ! command -v jq >/dev/null 2>&1; then
  printf 'herdr-quota: jq not found\n'
  exit 0
fi

# Only accept a JSON object; anything else is ignored rather than clobbering the file.
if ! printf '%s' "$input" | jq -e 'type == "object"' >/dev/null 2>&1; then
  printf 'herdr-quota: bad status-line input\n'
  exit 0
fi

now="$(date +%s)"

existing='{}'
if [ -r "$quota_file" ] && jq -e 'type == "object"' "$quota_file" >/dev/null 2>&1; then
  existing="$(cat "$quota_file")"
fi

merged="$(
  printf '%s' "$input" | jq -c --argjson old "$existing" --argjson now "$now" '
    def num: if type == "number" then . else null end;
    def window($key):
      (.rate_limits[$key]? // {}) as $w
      | ($w.used_percentage? | num) as $pct
      | ($w.resets_at? | num) as $reset
      | {} + (if $pct != null then {pct: $pct} else {} end)
           + (if $reset != null then {resets_at: $reset} else {} end);
    (window("five_hour")) as $five
    | (window("seven_day")) as $week
    | if ($five | length) == 0 and ($week | length) == 0 then
        $old
      else
        $old
        | .five_hour = ((.five_hour // {}) + $five)
        | .seven_day = ((.seven_day // {}) + $week)
        | .updated_at = $now
      end
  ' 2>/dev/null
)" || merged=''

if [ -n "$merged" ] && [ "$merged" != "$existing" ] && [ "$merged" != '{}' ]; then
  dir="$(dirname "$quota_file")"
  if mkdir -p "$dir" 2>/dev/null; then
    tmp="$(mktemp "$dir/.quota.XXXXXX" 2>/dev/null)" || tmp=''
    if [ -n "$tmp" ]; then
      if printf '%s\n' "$merged" >"$tmp" 2>/dev/null && mv -f "$tmp" "$quota_file" 2>/dev/null; then
        :
      else
        rm -f "$tmp"
      fi
    fi
  fi
fi

# Status line: model, then the freshest quota numbers we know.
printf '%s' "${merged:-$existing}" | jq -r --argjson stdin "$input" '
  ($stdin.model.display_name? // "claude") as $model
  | [ $model,
      (if .five_hour.pct? != null then "5h \(.five_hour.pct | round)%" else empty end),
      (if .seven_day.pct? != null then "wk \(.seven_day.pct | round)%" else empty end) ]
  | join(" · ")
' 2>/dev/null || printf 'claude\n'
