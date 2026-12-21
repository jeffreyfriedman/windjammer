#!/bin/bash
# Test script for Windjammer language compiler
# Tests compilation and integration tests

set -e
tmpd=$(mktemp -d "${TMPDIR:-/tmp}/test-all-examples.XXXXXX")
trap 'rm -rf "$tmpd"' EXIT

# Colors for output
GREEN='\033[0;32m'
RED='\033[0;31m'
BLUE='\033[0;34m'
YELLOW='\033[1;33m'
NC='\033[0m' # No Color

echo -e "${BLUE}========================================${NC}"
echo -e "${BLUE}  Windjammer Compiler Test Suite${NC}"
echo -e "${BLUE}========================================${NC}"
echo ""

# Track results
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib/test-count.sh"
PASSED=0
FAILED=0
FAILED_TESTS=()

# Test a command and track results
test_command() {
    local name="$1"
    local cmd="$2"
    local show_output="${3:-false}"
    
    echo -e "${YELLOW}Testing:${NC} $name"
    
    local log rc
    log=$(mktemp "$tmpd/test-all-examples.XXXXXX") || return 2
    # under `set -e` a failing command must count toward FAILED, not abort the script
    if eval "$cmd" > "$log" 2>&1; then rc=0; else rc=$?; fi
    [ "$show_output" = "true" ] && cat "$log"
    # a `cargo test` run that executed 0 tests (filter matched nothing) is a failure, not a pass
    if [ $rc -eq 0 ]; then
        case "$cmd" in "cargo test"*) if tc_require "$log" >&2; then rc=0; else rc=$?; fi ;; esac
    fi
    rm -f "$log"
    if [ $rc -eq 0 ]; then
        echo -e "${GREEN}✓${NC} $name passed"
        PASSED=$((PASSED + 1))
    else
        echo -e "${RED}✗${NC} $name failed"
        FAILED=$((FAILED + 1))
        FAILED_TESTS+=("$name")
    fi
}

# ============================================================================
# Part 1: Build Windjammer Compiler
# ============================================================================

echo -e "${BLUE}Part 1: Building Windjammer Compiler${NC}"
echo "----------------------------------------"
test_command "Windjammer compiler build" "cargo build --release --bin wj"
echo ""

# Add wj binary to PATH for integration tests
export PATH="$PWD/target/release:$PATH"

# ============================================================================
# Part 2: Workspace Tests
# ============================================================================

echo -e "${BLUE}Part 2: Workspace Tests${NC}"
echo "----------------------------------------"

test_command "Lib tests" "cargo test --workspace --lib --release" true
# zero-test-ok: test_command logs the run and applies tc_require to every cargo test
test_command "Compiler integration tests" "cargo test --release --test all compiler_tests" true
# Every program under examples/ runs or is checked (examples/EXAMPLES.toml); an unlisted or failing example fails here.
test_command "Examples gate (examples/EXAMPLES.toml)" "cargo test --release --features cli --test examples_gate" true
# zero-test-ok: test_command logs the run and applies tc_require to every cargo test
test_command "Verified example corpus (examples/verified)" "cargo test --release --test all verified_examples" true
echo ""

# ============================================================================
# Summary
# ============================================================================

echo -e "${BLUE}========================================${NC}"
echo -e "${BLUE}  Test Results${NC}"
echo -e "${BLUE}========================================${NC}"
echo ""
echo -e "${GREEN}Passed:${NC} $PASSED"
echo -e "${RED}Failed:${NC} $FAILED"
echo ""

if [ $FAILED -gt 0 ]; then
    echo -e "${RED}Failed tests:${NC}"
    for test in "${FAILED_TESTS[@]}"; do
        echo -e "  ${RED}✗${NC} $test"
    done
    echo ""
    exit 1
else
    echo -e "${GREEN}All tests passed! 🎉${NC}"
    echo ""
    exit 0
fi
