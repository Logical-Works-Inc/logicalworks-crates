//! The `gh` the Dependabot warm simulations run the workflow's scripts against.
//!
//! A repository kept in files under `$FAKE_DIR`: `runs.json`, `prs.json` and `tomls/<commit>`.
//! The selectors a script passes (`--workflow`, `--event`, `--branch`, `--commit`, `--author`,
//! `--state`, `--limit`) filter those files as GitHub's listing does, with GitHub's own default
//! limits when a script gives none; `--jq` runs through the real `jq`; a call with no `--repo`
//! fails because the runner has no checkout; the contents API answers raw text only to the raw
//! Accept header; a dispatch adds a queued run (visible after `dispatch.lag` listings); a rerun
//! turns a finished run into a running one and refuses an unfinished one. Every call's argv is
//! kept NUL-ended under `$FAKE_LOG`, and a write through `api` fires a tripwire.

/// The script, run as `gh`.
pub(crate) const FAKE_GH: &str = r##"#!/bin/sh
set -f
n=1
while [ -e "$FAKE_LOG/gh.$n.argv" ]; do n=$((n + 1)); done
: > "$FAKE_LOG/gh.$n.argv"
for word in "$@"; do printf '%s\0' "$word" >> "$FAKE_LOG/gh.$n.argv"; done
cat > /dev/null
json=""; jqx=""; repo=""; workflow=""; event=""; branch=""; commit=""; limit=""; author=""
state=""; accept=""; ref=""; field=""; failed=""; pos=""
prev=""
for word in "$@"; do
  case "$prev" in
    --json) json="$word" ;;
    --jq) jqx="$word" ;;
    --repo) repo="$word" ;;
    --workflow) workflow="$word" ;;
    --event) event="$word" ;;
    --branch) branch="$word" ;;
    --commit) commit="$word" ;;
    --limit) limit="$word" ;;
    --author) author="$word" ;;
    --state) state="$word" ;;
    -H) accept="$word" ;;
    --ref) ref="$word" ;;
    -f) field="$word" ;;
    *) case "$word" in -*) ;; *) pos="$pos $word" ;; esac ;;
  esac
  case "$word" in
    --failed) failed=1 ;;
    -X|--method|--input|-F|--field|--raw-field) : > "$FAKE_LOG/tripwire.api-write" ;;
  esac
  prev="$word"
done
set -- $pos
need_repo() {
  [ "$repo" = "$FAKE_REPO" ] || { echo "fatal: not a git repository (or any of the parent directories): .git" >&2; exit 1; }
}
refused() {
  if [ -e "$FAKE_DIR/$1" ]; then exit "$(cat "$FAKE_DIR/$1")"; fi
}
project='map(with_entries(select(.key as $key | ($fields | split(",") | index($key)) != null)))'
emit() {
  if [ -n "$jqx" ]; then printf '%s' "$1" | "$JQ" -r "$jqx"; else printf '%s\n' "$1"; fi
}
keep() {
  "$JQ" "$1" "$FAKE_DIR/runs.json" > "$FAKE_DIR/runs.tmp" && mv "$FAKE_DIR/runs.tmp" "$FAKE_DIR/runs.json"
}
case "$1" in
  api)
    refused exit.api
    case "$2" in
      "repos/$FAKE_REPO/contents/rust-toolchain.toml?ref="*) ;;
      *) echo "HTTP 404: Not Found" >&2; exit 1 ;;
    esac
    sha="${2##*ref=}"
    case "$sha" in *[!0123456789abcdef]*) echo "HTTP 422: no commit" >&2; exit 1 ;; esac
    [ "${#sha}" = 40 ] || { echo "HTTP 422: no commit" >&2; exit 1; }
    [ -e "$FAKE_DIR/tomls/$sha" ] || { echo "HTTP 404: Not Found" >&2; exit 1; }
    if [ "$accept" = "Accept: application/vnd.github.raw+json" ]; then
      cat "$FAKE_DIR/tomls/$sha"
    else
      printf '{"name":"rust-toolchain.toml","encoding":"base64","content":"Y2hhbm5lbA=="}\n'
    fi ;;
  pr)
    [ "$2" = list ] || exit 97
    need_repo
    refused exit.prs
    out=$("$JQ" -c --arg au "$author" --arg st "${state:-open}" --argjson lim "${limit:-30}" --arg fields "$json" \
      "[.[] | select(\$au == \"\" or \$au == \"app/\" + .author or \$au == .author) | select((.state | ascii_downcase) == (\$st | ascii_downcase))] | .[:\$lim] | $project" \
      "$FAKE_DIR/prs.json") || exit 1
    emit "$out" ;;
  run)
    need_repo
    case "$2" in
      list)
        [ -z "$commit" ] || refused "exit.list.$commit"
        refused exit.list
        out=$("$JQ" -c --arg wf "$workflow" --arg ev "$event" --arg br "$branch" --arg cm "$commit" --argjson lim "${limit:-20}" --arg fields "$json" \
          "[.[] | select(.lag == 0) | select((\$wf == \"\" or .workflow == \$wf) and (\$ev == \"\" or .event == \$ev) and (\$br == \"\" or .headBranch == \$br) and (\$cm == \"\" or .headSha == \$cm))] | .[:\$lim] | $project" \
          "$FAKE_DIR/runs.json") || exit 1
        keep 'map(if .lag > 0 then .lag -= 1 else . end)'
        emit "$out" ;;
      rerun)
        id="$3"
        refused exit.rerun
        refused "rerun.fail.$id"
        status=$("$JQ" -r --argjson id "$id" '[.[] | select(.databaseId == $id)] | (.[0].status // "none")' "$FAKE_DIR/runs.json") || exit 1
        [ "$status" = completed ] || { echo "run $id cannot be rerun; this workflow run is not finished" >&2; exit 1; }
        keep "map(if .databaseId == $id then .status = \"in_progress\" | .conclusion = \"\" else . end)"
        printf '%s%s\n' "$id" "${failed:+ failed}" >> "$FAKE_DIR/reruns"
        echo "Requested rerun of run $id" ;;
      *) exit 97 ;;
    esac ;;
  workflow)
    [ "$2" = run ] || exit 97
    need_repo
    refused exit.dispatch
    [ "$3" = ci.yml ] || { echo "could not find any workflows named $3" >&2; exit 1; }
    toolchain="${field#toolchain=}"
    [ "$toolchain" != "$field" ] || toolchain=""
    title=ci
    [ -z "$toolchain" ] || title="warm $toolchain"
    id=$(cat "$FAKE_DIR/nextid")
    echo $((id + 1)) > "$FAKE_DIR/nextid"
    lag=0
    [ ! -e "$FAKE_DIR/dispatch.lag" ] || lag=$(cat "$FAKE_DIR/dispatch.lag")
    keep "[{databaseId: $id, status: \"queued\", conclusion: \"\", displayTitle: \"$title\", event: \"workflow_dispatch\", headBranch: \"${ref:-main}\", headSha: \"0000000000000000000000000000000000000001\", workflow: \"ci.yml\", lag: $lag}] + ."
    printf '%s|%s\n' "$title" "${ref:-main}" >> "$FAKE_DIR/dispatched"
    echo "Created workflow_dispatch event for ci.yml at ${ref:-main}" ;;
  *) exit 97 ;;
esac
"##;
