#!/usr/bin/env bash
# Автоматическая проверка: загрузить ядро в QEMU без окна и убедиться,
# что оно дошло до конца загрузки. Используется в GitHub Actions.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

build_kernel --features qemu-exit
LOG="$BUILD/serial.log"
rm -f "$LOG"

MONITOR="$BUILD/monitor.sock"
rm -f "$MONITOR"
qemu-system-x86_64 "${QEMU_ARGS[@]}" \
    -display none -serial "file:$LOG" -monitor "unix:$MONITOR,server,nowait" \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 &
QEMU=$!

# Ждать, пока в журнале появится строка; отказ, если QEMU завершился или вышло время.
wait_for() {
    for _ in $(seq "$2"); do
        grep -aq "$1" "$LOG" 2>/dev/null && return 0
        kill -0 "$QEMU" 2>/dev/null || return 1
        sleep 0.5
    done
    return 1
}
# Отправить команды монитору QEMU.
monitor() {
    python3 - "$MONITOR" "$@" <<'PYTHON'
import socket, sys, time
link = socket.socket(socket.AF_UNIX)
link.connect(sys.argv[1])
time.sleep(0.3)
for command in sys.argv[2:]:
    link.send((command + "\n").encode())
    time.sleep(0.2)
PYTHON
}

# Сначала самопроверка при загрузке, затем настоящие нажатия клавиш:
# драйвер клавиатуры должен собрать из них строку.
booted=0
if wait_for "domovoy: boot ok" 240; then
    booted=1
    monitor "sendkey d" "sendkey o" "sendkey m" "sendkey o" "sendkey v" "sendkey o" "sendkey y" "sendkey ret"
    wait_for "\[keyboard\] line: domovoy" 40 || true
fi
monitor "quit" 2>/dev/null || true
wait "$QEMU" 2>/dev/null || true

echo "--- журнал ядра ---"
cat "$LOG" 2>/dev/null || true
echo "-------------------"

# Кроме итоговой строки проверяем ключевые события самопроверки и работу драйверов.
expected=(
    "loader: init loaded from its ELF image"
    "\[ping\] request 3, reply 6"
    "\[pong\] endpoint closed after 3 requests"
    "\[rogue\] send without a right: denied"
    "\[advisor\] oversized hint was rejected"
    "task 'init' exited with code 0"
    "\[pci\] port outside the granted range: denied"
    "\[pci\] [0-9]* devices found"
    "\[keyboard\] line: domovoy"
    "\[disk\] virtio disk ready"
    "\[files\] file boots: this is boot [0-9]* of this volume"
    "\[files\] file note.txt: 900 bytes written and read back through encryption"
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

# Текст файла не должен встречаться в образе диска: на диск идёт только шифртекст.
if grep -aq "DOMOVOY SECRET NOTE" "$DISK"; then
    echo "В образе диска найден незашифрованный текст файла." >&2
    missing=1
fi

if [ "$booted" -eq 1 ] && [ "$missing" -eq 0 ]; then
    echo "Проверка пройдена: ядро загрузилось, самопроверка и драйверы работают."
else
    echo "Проверка не пройдена." >&2
    exit 1
fi
