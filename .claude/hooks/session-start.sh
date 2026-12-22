#!/bin/sh
# Shows the goal, the task and recent landings. Never fails, and never compiles.
cd "${CLAUDE_PROJECT_DIR:-.}" 2>/dev/null || exit 0
if [ -x target/debug/xtask ]; then
  target/debug/xtask brief 2>/dev/null && exit 0
fi
echo "Read AGENTS.md. For your task and the state of the project run: cargo xtask brief"
echo "In a fresh clone run once: cargo xtask setup"
exit 0
