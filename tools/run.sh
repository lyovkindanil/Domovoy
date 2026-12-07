#!/usr/bin/env bash
# Собрать ядро и запустить Domovoy в окне QEMU.
# Журнал ядра дублируется в терминал. Закрыть: закройте окно QEMU.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

build_kernel
exec qemu-system-x86_64 "${QEMU_ARGS[@]}" -serial stdio "$@"
