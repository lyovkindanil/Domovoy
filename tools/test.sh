#!/usr/bin/env bash
# Автоматическая проверка: загрузить ядро в QEMU без окна и убедиться,
# что оно дошло до конца загрузки. Используется в GitHub Actions.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

build_kernel --features qemu-exit
LOG="$BUILD/serial.log"
rm -f "$LOG"

status=0
timeout 120 qemu-system-x86_64 "${QEMU_ARGS[@]}" \
    -display none -serial "file:$LOG" \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 || status=$?

echo "--- журнал ядра ---"
cat "$LOG" 2>/dev/null || true
echo "-------------------"

# Ядро пишет 0x10 в порт завершения, QEMU превращает это в код (0x10 << 1) | 1 = 33.
if [ "$status" -eq 33 ] && grep -q "domovoy: boot ok" "$LOG"; then
    echo "Проверка пройдена: ядро загрузилось."
else
    echo "Проверка не пройдена (код QEMU: $status)." >&2
    exit 1
fi
