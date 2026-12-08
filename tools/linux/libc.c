// Вторая проверочная программа Linux для Domovoy: на стандартной
// библиотеке C. Это обычная программа, собранная статически; тот же файл
// запускается в Linux и без изменений — в Domovoy.
//
// Сборка: gcc -O2 -static-pie -s
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/utsname.h>

// Переменная в локальной памяти потока: у каждого потока она своя.
static __thread int counter = 40;

static int by_length(const void *left, const void *right) {
    return (int)strlen(*(const char *const *)left) - (int)strlen(*(const char *const *)right);
}

int main(int count, char **arguments) {
    struct utsname names;
    uname(&names);
    printf("Hello from C with libc on %s, started as %s\n", names.sysname, count > 0 ? arguments[0] : "?");

    // Маленькая и большая память: библиотека берёт их у системы по-разному.
    char *text = malloc(64);
    unsigned char *big = malloc(1 << 20);
    strcpy(text, "malloc works");
    memset(big, 3, 1 << 20);
    unsigned long sum = 0;
    for (int at = 0; at < 1 << 20; at++) sum += big[at];
    printf("%s, sum of a megabyte of threes is %lu\n", text, sum);
    free(big);
    free(text);

    // Дробные числа: регистры для них система должна сохранять за программой.
    double third = 1.0 / 3.0;
    counter += 2;
    printf("one third is %.6f, thread counter is %d\n", third, counter);

    const char *words[] = {"compatibility", "is", "work", "a"};
    qsort(words, 4, sizeof *words, by_length);
    printf("sorted by length: %s %s %s %s\n", words[0], words[1], words[2], words[3]);

    // Файлов у программы пока нет: система должна ответить об этом внятно.
    FILE *file = fopen("/etc/hostname", "r");
    if (file == NULL) {
        printf("no files yet: %s\n", strerror(errno));
    } else {
        printf("a file opened, files work\n");
        fclose(file);
    }
    return 0;
}
