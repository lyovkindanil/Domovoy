// Проверочная программа Linux для Domovoy.
//
// Это обычная программа Linux: она собирается компилятором машины сборки
// и запускается в Linux как есть. Тот же файл без изменений запускает
// Domovoy. Библиотеки нет намеренно: программа говорит с системой
// напрямую, вызовами Linux, — видно, что именно система умеет.
//
// Сборка: gcc -O2 -static-pie -nostdlib -ffreestanding -fno-stack-protector

static long call(long number, long a, long b, long c, long d, long e, long f) {
    register long r10 __asm__("r10") = d;
    register long r8 __asm__("r8") = e;
    register long r9 __asm__("r9") = f;
    long result;
    __asm__ volatile("syscall" : "=a"(result) : "a"(number), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9) : "rcx", "r11", "memory");
    return result;
}

static unsigned long length(const char *text) {
    unsigned long count = 0;
    while (text[count]) count++;
    return count;
}

static void print(const char *text) { call(1, 1, (long)text, length(text), 0, 0, 0); }

static void number(unsigned long value) {
    char digits[24];
    int at = sizeof digits;
    digits[--at] = 0;
    do {
        digits[--at] = '0' + value % 10;
        value /= 10;
    } while (value);
    print(digits + at);
}

struct names {
    char system[65], node[65], release[65], version[65], machine[65], domain[65];
};

int main(int count, char **arguments) {
    print("Hello from a Linux program, started as ");
    print(count > 0 ? arguments[0] : "?");
    print("\n");

    struct names names;
    if (call(63, (long)&names, 0, 0, 0, 0, 0) == 0) {
        print("system: ");
        print(names.system);
        print(" on ");
        print(names.machine);
        print("\n");
    }

    // Куча: просим память у системы, пишем в неё и читаем обратно.
    char *heap = (char *)call(12, 0, 0, 0, 0, 0, 0);
    char *end = (char *)call(12, (long)heap + 3 * 4096 + 100, 0, 0, 0, 0, 0);
    unsigned long sum = 0;
    if (end == heap + 3 * 4096 + 100) {
        for (long at = 0; at < end - heap; at++) heap[at] = (char)(at * 7);
        for (long at = 0; at < end - heap; at++) sum += (unsigned char)heap[at];
    }
    // Отображение: 64 КиБ чистой памяти.
    unsigned char *map = (unsigned char *)call(9, 0, 65536, 3, 0x22, -1, 0);
    unsigned long zeros = 0;
    if ((long)map > 0) {
        for (long at = 0; at < 65536; at++) zeros += map[at] == 0;
        map[65535] = 1;
    }
    print("memory: heap sum ");
    number(sum);
    print(", fresh map zero bytes ");
    number(zeros);
    print("\n");

    // Вызов, которого нет: система должна отказать, а не упасть.
    long refused = call(999, 0, 0, 0, 0, 0, 0);
    print(refused == -38 ? "unknown call refused politely\n" : "unknown call: unexpected answer\n");

    if (count > 1 || (count > 0 && arguments[0][length(arguments[0]) - 1] == 'x')) {
        // Запущена под именем на x: лезем в чужую память. Система должна
        // остановить программу, и только её.
        print("now touching memory that is not mine\n");
        *(volatile long *)8 = 1;
    }
    return 7;
}

__asm__(".global _start\n"
        "_start:\n"
        "    xor %ebp, %ebp\n"
        "    mov (%rsp), %rdi\n"
        "    lea 8(%rsp), %rsi\n"
        "    and $-16, %rsp\n"
        "    call main\n"
        "    mov %eax, %edi\n"
        "    mov $231, %eax\n"
        "    syscall\n");
