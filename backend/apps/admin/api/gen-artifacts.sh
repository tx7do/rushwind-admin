#!/usr/bin/env bash
# gen-artifacts.sh — 从契约树生成 fork 面 OpenAPI 资产与 TS 客户端，
# 并对 admin 面做只读兼容校验（绝不覆盖三棵上游前端快照）。
#
# 用法（任意 cwd）：
#   bash backend/apps/admin/api/gen-artifacts.sh [ts|openapi|all] [--check]
#
#   ts        生成 frontend/admin/fork/generated/**，并校验 admin TS 快照
#   openapi   生成 backend/apps/admin/assets/fork/<root>.openapi.yaml
#   all       两者（默认）
#   --check   全部生成到临时目录，与入库产物逐字节比较；不写工作树
#
# 工具（版本钉在 codegen-tools.env）：buf、protoc-gen-typescript-http、
# protoc-gen-openapi 必须在 PATH。生成物入库；CI 用 --check 防漂移。
#
# admin 快照校验是"兼容子集"而不是逐字节相等：三棵前端快照由上游生成，
# 可能落后于当前契约（已知增量：TOO_MANY_ATTEMPTS、Role.homePath、
# User.homePath）。校验拒绝快照里存在、而重新生成的客户端不再存在的行
# （删除/改名/重排都会命中），允许重新生成侧的新增行——这正是"冻结前端
# 必须仍是当前契约子集"的兼容方向。
set -euo pipefail
export LC_ALL=C

HERE="$(cd "$(dirname "$0")" && pwd)"
API_ROOT="$HERE"
REPO_ROOT="$(cd "$HERE/../../../.." && pwd)"
ASSET_DIR="$REPO_ROOT/backend/apps/admin/assets/fork"
FORK_TS_DIR="$REPO_ROOT/frontend/admin/fork/generated"
SNAPSHOT_REL="src/api/generated/admin/service/v1/index.ts"
ADMIN_GENERATED_REL="admin/service/v1/index.ts"

# shellcheck source=/dev/null
source "$HERE/codegen-tools.env"

MODE="all"
CHECK=0
for arg in "$@"; do
  case "$arg" in
    ts|openapi|all) MODE="$arg" ;;
    --check) CHECK=1 ;;
    -h|--help) sed -n '2,25p' "$0"; exit 0 ;;
    *) echo "unknown argument: $arg" >&2; exit 64 ;;
  esac
done

require_tool() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "missing tool: $1 — install it per codegen-tools.env" >&2
    exit 69
  fi
}
require_tool buf
require_tool protoc-gen-typescript-http
require_tool protoc-gen-openapi

BUF_ACTUAL="$(buf --version)"
echo "buf:                        $BUF_ACTUAL"
echo "protoc-gen-typescript-http: $(command -v protoc-gen-typescript-http)"
echo "protoc-gen-openapi:         $(command -v protoc-gen-openapi)"
if [ "$BUF_ACTUAL" != "$BUF_VERSION" ]; then
  echo "note: pinned buf is $BUF_VERSION (CI uses it); local $BUF_ACTUAL is accepted" >&2
fi

WORK="$(mktemp -d)"
cleanup() { rm -rf "$WORK"; }
trap cleanup EXIT

cd "$API_ROOT"

fork_roots() {
  local d
  for d in fork/protos/*/; do
    [ -d "$d" ] || continue
    basename "$d"
  done
}

run_generate() {
  # $1: log path, rest: buf args. Keeps plugin warnings out of the happy
  # path; a failure replays the log.
  local log="$1"
  shift
  if ! buf generate "$@" >"$log" 2>&1; then
    echo "buf generate failed: $*" >&2
    tail -30 "$log" >&2
    return 1
  fi
}

# --- admin face: regenerate for verification only -------------------------

generate_admin_ts() {
  local out="$1"
  run_generate "$WORK/admin-ts.log" \
    --template buf.ts.admin.gen.yaml --output "$out"
  if [ ! -f "$out/$ADMIN_GENERATED_REL" ]; then
    echo "admin TS was not generated at $out/$ADMIN_GENERATED_REL" >&2
    return 1
  fi
}

check_admin_ts() {
  local out="$1"
  local generated="$out/$ADMIN_GENERATED_REL"
  local fe snap removals additions

  for fe in vue-element vue-vben; do
    if ! cmp -s "$REPO_ROOT/frontend/admin/react/$SNAPSHOT_REL" \
        "$REPO_ROOT/frontend/admin/$fe/$SNAPSHOT_REL"; then
      echo "the three frontend snapshots' generated clients are not identical" >&2
      return 1
    fi
  done

  for fe in react vue-element vue-vben; do
    snap="$REPO_ROOT/frontend/admin/$fe/$SNAPSHOT_REL"
    if cmp -s "$snap" "$generated"; then
      echo "admin TS vs $fe: byte-identical"
      continue
    fi
    # A removal means the contract dropped or renamed a line the frozen
    # snapshot still carries — the incompatible direction.
    removals="$(diff -u "$snap" "$generated" | grep -E '^-' | grep -vE '^---' || true)"
    if [ -n "$removals" ]; then
      echo "admin TS vs $fe: the regenerated client REMOVES contract surface" >&2
      diff -u "$snap" "$generated" | head -40 >&2 || true
      return 1
    fi
    additions="$(diff -u "$snap" "$generated" | grep -E '^\+' | grep -vE '^\+\+\+' | wc -l || true)"
    echo "admin TS vs $fe: compatible (snapshot is a subset; regenerated client adds $additions line(s))"
  done
}

# --- fork TS --------------------------------------------------------------

write_ts() {
  run_generate "$WORK/fork-ts.log" \
    --template buf.ts.fork.gen.yaml --output "$FORK_TS_DIR"
  echo "fork TS -> $FORK_TS_DIR"
  generate_admin_ts "$WORK/admin-ts"
  check_admin_ts "$WORK/admin-ts"
}

check_ts() {
  if [ ! -d "$FORK_TS_DIR" ]; then
    echo "fork TS missing: $FORK_TS_DIR (run: gen-artifacts.sh ts)" >&2
    return 1
  fi
  local out="$WORK/ts-fork"
  run_generate "$WORK/fork-ts-check.log" \
    --template buf.ts.fork.gen.yaml --output "$out"
  if ! diff -ru "$FORK_TS_DIR" "$out" >"$WORK/ts-diff.log" 2>&1; then
    echo "fork TS is stale — rerun: gen-artifacts.sh ts" >&2
    head -40 "$WORK/ts-diff.log" >&2 || true
    return 1
  fi
  echo "fork TS: up to date"
  generate_admin_ts "$WORK/admin-ts"
  check_admin_ts "$WORK/admin-ts"
}

# --- fork OpenAPI ---------------------------------------------------------

generate_fork_openapi() {
  local root="$1" out="$2"
  run_generate "$WORK/openapi-$root.log" \
    --template buf.openapi.fork.gen.yaml \
    --path "fork/protos/$root" --output "$out"
  if [ ! -f "$out/openapi.yaml" ]; then
    echo "fork OpenAPI was not generated for $root at $out/openapi.yaml" >&2
    return 1
  fi
}

write_openapi() {
  local roots root out
  roots="$(fork_roots)"
  if [ -z "$roots" ]; then
    echo "no fork proto roots under fork/protos" >&2
    return 1
  fi
  mkdir -p "$ASSET_DIR"
  for root in $roots; do
    out="$WORK/openapi-$root"
    generate_fork_openapi "$root" "$out"
    cp "$out/openapi.yaml" "$ASSET_DIR/$root.openapi.yaml"
    echo "fork OpenAPI $root -> $ASSET_DIR/$root.openapi.yaml"
  done
  # Drop assets whose proto root no longer exists (generator-owned files only).
  for out in "$ASSET_DIR"/*.openapi.yaml; do
    [ -e "$out" ] || continue
    root="$(basename "$out" .openapi.yaml)"
    if ! printf '%s\n' $roots | grep -qx "$root"; then
      rm -f "$out"
      echo "pruned stale fork OpenAPI asset: $out"
    fi
  done
}

check_openapi() {
  local roots root out failed=0
  roots="$(fork_roots)"
  if [ -z "$roots" ]; then
    echo "no fork proto roots under fork/protos" >&2
    return 1
  fi
  for root in $roots; do
    out="$WORK/openapi-$root"
    generate_fork_openapi "$root" "$out"
    if [ ! -f "$ASSET_DIR/$root.openapi.yaml" ]; then
      echo "missing fork OpenAPI asset: $ASSET_DIR/$root.openapi.yaml (run: gen-artifacts.sh openapi)" >&2
      failed=1
      continue
    fi
    if ! cmp -s "$ASSET_DIR/$root.openapi.yaml" "$out/openapi.yaml"; then
      echo "fork OpenAPI is stale: $root — rerun: gen-artifacts.sh openapi" >&2
      diff -u "$ASSET_DIR/$root.openapi.yaml" "$out/openapi.yaml" | head -40 >&2 || true
      failed=1
    fi
  done
  for out in "$ASSET_DIR"/*.openapi.yaml; do
    [ -e "$out" ] || continue
    root="$(basename "$out" .openapi.yaml)"
    if ! printf '%s\n' $roots | grep -qx "$root"; then
      echo "stale fork OpenAPI asset: $out (no matching proto root)" >&2
      failed=1
    fi
  done
  if [ "$failed" -ne 0 ]; then
    return 1
  fi
  echo "fork OpenAPI: up to date"
}

# --- dispatch -------------------------------------------------------------

if [ "$CHECK" -eq 1 ]; then
  case "$MODE" in
    ts) check_ts ;;
    openapi) check_openapi ;;
    all) check_ts; check_openapi ;;
  esac
else
  case "$MODE" in
    ts) write_ts ;;
    openapi) write_openapi ;;
    all) write_ts; write_openapi ;;
  esac
fi
