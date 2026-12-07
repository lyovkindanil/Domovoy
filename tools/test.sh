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
# Кроме итоговой строки проверяем ключевые события самопроверки.
expected=(
    "loader: init loaded from its ELF image"
    "\[ping\] request 3, reply 6"
    "\[pong\] endpoint closed after 3 requests"
    "\[rogue\] send without a right: denied"
    "\[advisor\] oversized hint was rejected"
    "task 'init' exited with code 0"
    "upper half: kernel moved to 0xffffffff80000000"
    "memory protection: kernel has"
    "timer: local APIC, clock measured at"
    "processors: ${DOMOVOY_CPUS:-2} found in ACPI tables, ${DOMOVOY_CPUS:-2} online"
    "task 'injector' killed: tried to run data as code"
    "task 'rogue' killed: page fault at 0xffff800000100000"
    "task 'ping' exited with code 0"
    "domovoy: boot ok"
)
missing=0
for line in "${expected[@]}"; do
    if ! grep -aq "$line" "$LOG"; then
        echo "В журнале нет ожидаемой строки: $line" >&2
        missing=1
    fi
done

if [ "$status" -eq 33 ] && [ "$missing" -eq 0 ]; then
    echo "Проверка пройдена: ядро загрузилось, задачи и обмен сообщениями работают."
else
    echo "Проверка не пройдена (код QEMU: $status)." >&2
    exit 1
fi
