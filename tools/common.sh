# Общая часть скриптов запуска: сборка ядра и подготовка загрузочного раздела.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUILD="$ROOT/build"
ESP="$BUILD/esp"

find_ovmf() {
    local dir
    for dir in /usr/share/OVMF /usr/share/ovmf /usr/share/edk2/ovmf /usr/share/edk2/x64 /opt/homebrew/share/qemu /usr/local/share/qemu; do
        local code vars
        for code in OVMF_CODE_4M.fd OVMF_CODE.fd OVMF_CODE.4m.fd edk2-x86_64-code.fd; do
            if [ -f "$dir/$code" ]; then
                OVMF_CODE="$dir/$code"
                for vars in OVMF_VARS_4M.fd OVMF_VARS.fd OVMF_VARS.4m.fd edk2-i386-vars.fd; do
                    if [ -f "$dir/$vars" ]; then
                        OVMF_VARS="$dir/$vars"
                        return 0
                    fi
                done
            fi
        done
    done
    echo "Не найдена прошивка OVMF. Установите пакет ovmf (Linux) или qemu (macOS)." >&2
    return 1
}

# Образ диска для виртуальной машины. Создаётся пустым один раз и переживает
# перезапуски. Шифрованный том на нём создаёт программа установки файлов.
make_disk() {
    DISK="$BUILD/disk.img"
    if [ ! -f "$DISK" ]; then
        mkdir -p "$BUILD"
        truncate -s 16M "$DISK"
    fi
    # Программы, которых нет в образе ядра: они лежат на диске файлами.
    # В DOMOVOY_FILES можно назвать ещё файлы в виде «имя=путь» через пробел.
    # Если не названы, на диск идёт набор настоящих корневых сертификатов:
    # с ним программа связи проверяет узлы в интернете.
    local files="${DOMOVOY_FILES-ca.der=$ROOT/assets/roots/roots.der}"
    # Проверочная программа Linux: собирается компилятором этой машины как
    # обычная программа Linux и кладётся на диск без изменений (второй раз —
    # под именем, при котором она нарочно лезет в чужую память).
    local linux=""
    if command -v gcc >/dev/null && [ "$(uname -sm)" = "Linux x86_64" ]; then
        mkdir -p "$BUILD/linux"
        gcc -O2 -static-pie -nostdlib -ffreestanding -fno-stack-protector -Wl,-z,max-page-size=0x1000 \
            -o "$BUILD/linux/lhello" "$ROOT/tools/linux/hello.c"
        linux="lhello=$BUILD/linux/lhello lhellox=$BUILD/linux/lhello"
        # Вторая программа — на стандартной библиотеке C, собранная статически.
        if gcc -O2 -static-pie -s -o "$BUILD/linux/lclib" "$ROOT/tools/linux/libc.c" 2>/dev/null; then
            linux="$linux lclib=$BUILD/linux/lclib"
        else
            echo "Нет статической библиотеки C: вторая программа Linux на диск не попадёт." >&2
        fi
    else
        echo "Нет gcc для Linux x86_64: проверочная программа Linux на диск не попадёт." >&2
    fi
    (cd "$ROOT/tools/install" && cargo run --quiet --release -- \
        "$DISK" "hello=$ROOT/user/target/x86_64-unknown-none/release/hello" \
        "about=$ROOT/user/target/x86_64-unknown-none/release/about" \
        "settings=$ROOT/user/target/x86_64-unknown-none/release/settings" \
        "assistant=$ROOT/user/target/x86_64-unknown-none/release/assistant" \
        $linux $files)
}

# build_kernel [дополнительные аргументы cargo]
build_kernel() {
    (cd "$ROOT/kernel" && cargo build --release "$@")
    mkdir -p "$ESP/EFI/BOOT"
    # Прошивка UEFI ищет загрузчик по этому стандартному пути.
    cp "$ROOT/kernel/target/x86_64-unknown-uefi/release/domovoy-kernel.efi" "$ESP/EFI/BOOT/BOOTX64.EFI"
    find_ovmf
    make_disk
    cp "$OVMF_VARS" "$BUILD/ovmf-vars.fd"
    QEMU_ARGS=(
        -machine q35 -cpu qemu64,+rdrand -m 512M -smp "${DOMOVOY_CPUS:-2}"
        -drive "if=pflash,format=raw,readonly=on,file=$OVMF_CODE"
        -drive "if=pflash,format=raw,file=$BUILD/ovmf-vars.fd"
        -drive "format=raw,file=fat:rw:$ESP"
        -drive "if=none,id=disk0,format=raw,file=$DISK"
        -device virtio-blk-pci,drive=disk0,disable-legacy=off
        -netdev user,id=net0
        -device virtio-net-pci,netdev=net0,romfile=,disable-legacy=off
    )
}
