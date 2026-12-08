#!/usr/bin/env bash
# Автоматическая проверка: загрузить ядро в QEMU без окна и убедиться,
# что оно дошло до конца загрузки. Используется в GitHub Actions.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

# Сертификаты для проверки защищённых соединений создаются заново при каждом
# запуске: два своих удостоверяющих центра и подписанные ими сертификаты
# узлов. Первый центр и узел domovoy.test подписывают на эллиптических
# кривых, второй центр и узел api.domovoy.test — ключами RSA, как многие
# настоящие узлы. Сертификаты обоих центров попадают на диск как доверенные.
TLS_DIR="$BUILD/tls"
rm -rf "$TLS_DIR"
mkdir -p "$TLS_DIR"
(
    cd "$TLS_DIR"
    openssl ecparam -name prime256v1 -genkey -noout -out ca.key
    openssl req -x509 -new -key ca.key -sha256 -days 2 -subj "/CN=Domovoy test authority" \
        -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign" -out ca.pem
    openssl x509 -in ca.pem -outform DER -out ca.der
    openssl ecparam -name prime256v1 -genkey -noout -out node.key
    openssl req -new -key node.key -subj "/CN=domovoy.test" -out node.csr
    printf "subjectAltName=DNS:domovoy.test\n" > node.ext
    openssl x509 -req -in node.csr -CA ca.pem -CAkey ca.key -CAcreateserial -sha256 -days 2 -extfile node.ext -out node.pem
    openssl req -x509 -newkey rsa:2048 -nodes -keyout rsa-ca.key -sha256 -days 2 -subj "/CN=Domovoy test RSA authority" \
        -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign" -out rsa-ca.pem
    openssl x509 -in rsa-ca.pem -outform DER -out rsa-ca.der
    openssl req -new -newkey rsa:2048 -nodes -keyout api.key -subj "/CN=api.domovoy.test" -out api.csr
    printf "subjectAltName=DNS:api.domovoy.test\n" > api.ext
    openssl x509 -req -in api.csr -CA rsa-ca.pem -CAkey rsa-ca.key -CAcreateserial -sha256 -days 2 -extfile api.ext -out api.pem
    # Сертификат с истёкшим сроком: имя и подпись верные, но он давно не действует.
    openssl ecparam -name prime256v1 -genkey -noout -out old.key
    openssl req -new -key old.key -subj "/CN=old.domovoy.test" -out old.csr
    printf "subjectAltName=DNS:old.domovoy.test\n" > old.ext
    printf "[ca]\ndefault_ca=d\n[d]\ndatabase=index.txt\nnew_certs_dir=.\nserial=serial\npolicy=p\n[p]\ncommonName=supplied\n" > old.cnf
    : > index.txt
    echo 01 > serial
    openssl ca -batch -config old.cnf -in old.csr -out old.pem -startdate 20200101000000Z -enddate 20200201000000Z \
        -cert ca.pem -keyfile ca.key -extfile old.ext -notext -md sha256
    cat rsa-ca.der ca.der > trusted.der
) >/dev/null 2>&1
DOMOVOY_FILES="ca.der=$TLS_DIR/trusted.der"

build_kernel --features qemu-exit
LOG="$BUILD/serial.log"
rm -f "$LOG"

# Узел, с которым система поговорит по UDP и TCP: отвечает на датаграмму её
# же текстом и отдаёт по TCP ответ, который не помещается в один отрезок.
NET_PORT_FILE="$BUILD/net-port"
rm -f "$NET_PORT_FILE"
python3 - "$NET_PORT_FILE" "$TLS_DIR" <<'PYTHON' &
import socket, ssl, sys, threading
tcp = socket.socket()
tcp.bind(("127.0.0.1", 0))
tcp.listen()
port = tcp.getsockname()[1]
udp = socket.socket(type=socket.SOCK_DGRAM)
udp.bind(("127.0.0.1", port))
# Защищённый узел на следующем порту: TLS 1.3 с сертификатом domovoy.test.
secure = socket.socket()
secure.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
secure.bind(("127.0.0.1", port + 1))
secure.listen()
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.minimum_version = ssl.TLSVersion.TLSv1_3
context.load_cert_chain(sys.argv[2] + "/node.pem", sys.argv[2] + "/node.key")
def protected():
    while True:
        link, _ = secure.accept()
        try:
            with context.wrap_socket(link, server_side=True) as channel:
                channel.recv(2048)
                channel.sendall(b"HTTP/1.0 200 OK\r\n\r\ndomovoy tls works\n")
        except (ssl.SSLError, OSError):
            pass  # клиент отказался от соединения — так и должно быть при чужом имени
threading.Thread(target=protected, daemon=True).start()
# Узел на четвёртом порту предъявляет сертификат с истёкшим сроком.
expired = socket.socket()
expired.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
expired.bind(("127.0.0.1", port + 3))
expired.listen()
expired_context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
expired_context.minimum_version = ssl.TLSVersion.TLSv1_3
expired_context.load_cert_chain(sys.argv[2] + "/old.pem", sys.argv[2] + "/old.key")
def outdated():
    while True:
        link, _ = expired.accept()
        try:
            with expired_context.wrap_socket(link, server_side=True) as channel:
                channel.recv(2048)
                channel.sendall(b"HTTP/1.0 200 OK\r\n\r\nthis must not be read\n")
        except (ssl.SSLError, OSError):
            pass
threading.Thread(target=outdated, daemon=True).start()
# Узел на третьем порту изображает модель Claude: сертификат с подписью RSA,
# запрос POST с ключом доступа и вопросом, длинный ответ по кускам.
import json
model = socket.socket()
model.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
model.bind(("127.0.0.1", port + 2))
model.listen()
model_context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
model_context.minimum_version = ssl.TLSVersion.TLSv1_3
model_context.load_cert_chain(sys.argv[2] + "/api.pem", sys.argv[2] + "/api.key")
def answer(channel):
    data = b""
    while b"\r\n\r\n" not in data:
        data += channel.recv(4096)
    head, body = data.split(b"\r\n\r\n", 1)
    lines = head.decode().split("\r\n")
    headers = {key.lower(): value.strip() for key, value in (line.split(":", 1) for line in lines[1:])}
    while len(body) < int(headers["content-length"]):
        body += channel.recv(4096)
    asked = json.loads(body)
    if lines[0] != "POST /v1/messages HTTP/1.1" or headers.get("anthropic-version") is None:
        status, reply = "400 Bad Request", {"type": "error", "error": {"type": "invalid_request_error", "message": "bad request"}}
    elif headers.get("x-api-key") != "testkey123":
        status, reply = "401 Unauthorized", {"type": "error", "error": {"type": "authentication_error", "message": "invalid x-api-key"}}
    else:
        # Разговор: реплики чередуются, последняя — новый вопрос.
        turns = asked["messages"]
        roles = [turn["role"] for turn in turns]
        if len(turns) % 2 == 0 or roles != ["user", "assistant"] * (len(turns) // 2) + ["user"]:
            raise ValueError("bad turns")
        question = turns[-1]["content"]
        if len(turns) > 1:
            question += " after %d turns, first: %s" % (len(turns) - 1, turns[0]["content"])
        text = "Domovoy heard: " + question + '. Quote: "ok".\n' + "Привет, домовой 🏠. " * 400 + "The END"
        status, reply = "200 OK", {"id": "msg_test", "type": "message", "role": "assistant", "model": asked["model"],
            "content": [{"type": "thinking", "thinking": "", "signature": "x"}, {"type": "text", "text": text}],
            "stop_reason": "end_turn", "usage": {"input_tokens": 10, "output_tokens": 20}}
    # ensure_ascii по умолчанию: русские буквы и значки уйдут в виде \uXXXX и пар.
    payload = json.dumps(reply).encode()
    channel.sendall(("HTTP/1.1 " + status + "\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n").encode())
    for start in range(0, len(payload), 1000):
        piece = payload[start:start + 1000]
        channel.sendall(b"%x\r\n" % len(piece) + piece + b"\r\n")
    channel.sendall(b"0\r\n\r\n")
def modelled():
    while True:
        link, _ = model.accept()
        try:
            with model_context.wrap_socket(link, server_side=True) as channel:
                answer(channel)
        except (ssl.SSLError, OSError, ValueError, KeyError):
            pass
threading.Thread(target=modelled, daemon=True).start()
open(sys.argv[1], "w").write(str(port))
def datagrams():
    while True:
        data, sender = udp.recvfrom(2048)
        if len(data) > 12 and data[2:6] == b"\x01\x00\x00\x01":
            # Вопрос сервера имён: на любое имя отвечаем одним адресом.
            record = b"\xc0\x0c\x00\x01\x00\x01\x00\x00\x00\x3c\x00\x04" + bytes([93, 184, 216, 34])
            udp.sendto(data[:2] + b"\x81\x80\x00\x01\x00\x01\x00\x00\x00\x00" + data[12:] + record, sender)
            continue
        udp.sendto(b"echo " + data, sender)
threading.Thread(target=datagrams, daemon=True).start()
while True:
    link, _ = tcp.accept()
    link.recv(2048)
    link.sendall(b"HTTP/1.0 200 OK\r\n\r\n" + b"domovoy tcp works\n" * 195 + b"\n")
    link.close()
PYTHON
SERVER=$!
trap 'kill "$SERVER" 2>/dev/null' EXIT
for _ in $(seq 50); do
    [ -s "$NET_PORT_FILE" ] && break
    sleep 0.1
done
NET_PORT="$(cat "$NET_PORT_FILE")"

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
    try:
        link.send((command + "\n").encode())
    except OSError:
        break  # виртуальная машина уже завершилась
    time.sleep(0.2)
PYTHON
}

# Сначала самопроверка при загрузке, затем настоящие нажатия клавиш:
# драйвер клавиатуры должен собрать из них строку.
booted=0
powered_off=0
if wait_for "domovoy: boot ok" 240; then
    booted=1
    # Набрать строку на клавиатуре виртуальной машины и нажать Enter.
    type_line() {
        local keys=() symbol
        while IFS= read -r -n1 symbol; do
            case "$symbol" in
                " ") keys+=("sendkey spc") ;;
                ".") keys+=("sendkey dot") ;;
                "") ;;
                *) keys+=("sendkey $symbol") ;;
            esac
        done <<<"$1"
        monitor "${keys[@]}" "sendkey ret"
    }
    wait_for "\[shell\] ready" 40 || true
    type_line "ls"
    wait_for "\[shell\] [0-9]* files" 40 || true
    type_line "write memo kept safe"
    type_line "cat memo"
    type_line "run hello"
    wait_for "\[hello\] my rights" 40 || true
    # Программа Linux, собранная для Linux и не изменённая: её вызовы
    # разбирает служба linux. Под вторым именем она лезет в чужую память.
    type_line "linux lhello"
    wait_for "task 'lhello' exited with code 7" 40 || true
    type_line "linux lclib"
    wait_for "task 'lclib' exited with code 0" 60 || true
    type_line "linux lhellox"
    wait_for "\[linux\] lhellox was stopped by the system" 40 || true
    type_line "ping 10.0.2.2"
    wait_for "\[shell\] 10.0.2.2 answered" 40 || true
    # Защищённое соединение (TLS 1.3): узел предъявляет сертификат,
    # подписанный доверенным центром. С чужим именем соединения быть не должно.
    type_line "tls 10.0.2.2 $((NET_PORT + 1)) domovoy.test"
    wait_for "\[shell\] tls answer" 60 || true
    type_line "tls 10.0.2.2 $((NET_PORT + 1)) other.test"
    wait_for "\[shell\] tls failed at step 2 (other" 60 || true
    # Сертификат с истёкшим сроком тоже не годится.
    type_line "tls 10.0.2.2 $((NET_PORT + 3)) old.domovoy.test"
    wait_for "\[shell\] tls failed at step 2 (old" 60 || true
    # Вопрос модели: узел с сертификатом RSA изображает Claude. Сначала
    # ключа доступа нет, потом он неверный, потом верный.
    type_line "askat 10.0.2.2 $((NET_PORT + 2)) api.domovoy.test hello model"
    wait_for "\[shell\] no access key on disk" 30 || true
    type_line "write claude.key wrongkey"
    wait_for "\[shell\] saved claude.key" 30 || true
    type_line "askat 10.0.2.2 $((NET_PORT + 2)) api.domovoy.test hello model"
    wait_for "\[shell\] claude refused" 90 || true
    type_line "write claude.key testkey123"
    wait_for "\[shell\] saved claude.key (10 bytes)" 30 || true
    type_line "askat 10.0.2.2 $((NET_PORT + 2)) api.domovoy.test hello model"
    wait_for "\[shell\] claude: \.\.\." 90 || true
    # Тот же узел назначаем для вопросов из панели Domovoy AI.
    type_line "model 10.0.2.2 $((NET_PORT + 2)) api.domovoy.test"
    wait_for "\[shell\] model service configured" 30 || true
    # Больше запусков, чем мест в списке задач: система должна возвращать
    # себе место и память завершённых программ.
    type_line "mem"
    type_line "repeat 90 hello"
    wait_for "\[shell\] started hello 90 times out of 90" 120 || true
    type_line "mem"
    sleep 1
    # Программа с диска открывает окно. Пока оно активно, клавиши идут ей.
    type_line "open about"
    wait_for "\[screen\] window About opened" 40 || true
    monitor "sendkey k"
    wait_for "\[about\] key k" 20 || true
    # Обычной программе менять настройки системы нельзя.
    monitor "sendkey s"
    wait_for "window About may not change settings" 20 || true
    # Мышь: щелчок по окну терминала делает его активным, кнопка на панели
    # задач возвращает наверх окно About, затем его тащат за заголовок и
    # закрывают кнопкой в углу.
    monitor "mouse_move -100 0" "mouse_move -100 0" "mouse_move -100 0" "mouse_button 1" "mouse_button 0"
    wait_for "active window: Terminal" 20 || true
    # Кнопки окна: развернуть на весь экран, вернуть, свернуть; кнопка на
    # панели задач возвращает свёрнутое окно.
    monitor "mouse_move 102 -43" "mouse_move 102 -43" "mouse_move 102 -43" "mouse_move 102 -43" \
        "mouse_move 102 -43" "mouse_move 102 -43" "mouse_move 102 -43" "mouse_move 102 -43" "mouse_button 1" "mouse_button 0"
    wait_for "window Terminal resized to 1256x656" 20 || true
    monitor "mouse_move 40 0" "mouse_button 1" "mouse_button 0"
    wait_for "window Terminal resized to 1186x624" 20 || true
    monitor "mouse_move -80 0" "mouse_button 1" "mouse_button 0"
    wait_for "window Terminal minimized" 20 || true
    monitor "mouse_move -121 88" "mouse_move -121 88" "mouse_move -121 88" "mouse_move -121 88" \
        "mouse_move -121 88" "mouse_move -121 88" "mouse_move -121 88" "mouse_move -121 88" "mouse_button 1" "mouse_button 0"
    wait_for "window Terminal restored" 20 || true
    # Размер окна мышью: тянем терминал за правый нижний угол и обратно.
    monitor "mouse_move 120 -8" "mouse_move 120 -8" "mouse_move 120 -8" "mouse_move 120 -8" "mouse_move 120 -8" \
        "mouse_move 120 -8" "mouse_move 120 -8" "mouse_move 120 -8" "mouse_move 120 -8" \
        "mouse_button 1" "mouse_move -100 -50" "mouse_move -100 -50" "mouse_button 0"
    wait_for "window Terminal resized to 986x524" 20 || true
    monitor "mouse_button 1" "mouse_move 100 50" "mouse_move 100 50" "mouse_button 0"
    sleep 2
    monitor "mouse_move -111 -36" "mouse_move -111 -36" "mouse_move -111 -36" "mouse_move -111 -36" \
        "mouse_move -111 -36" "mouse_move -111 -36" "mouse_move -111 -36" "mouse_move -111 -36"
    monitor "mouse_move -50 90" "mouse_move 0 90" "mouse_move 0 90" "mouse_move 0 90" "mouse_button 1" "mouse_button 0"
    wait_for "active window: About" 20 || true
    monitor "mouse_move 102 -107" "mouse_move 102 -107" "mouse_move 102 -107" "mouse_move 102 -107" \
        "mouse_move 102 -107" "mouse_move 102 -107" "mouse_button 1" "mouse_move -60 60" "mouse_move -60 60" "mouse_button 0"
    wait_for "window About placed" 20 || true
    monitor "mouse_move 100 0" "mouse_move 100 0" "mouse_move 90 0" "mouse_button 1" "mouse_button 0"
    wait_for "task 'about' exited" 20 || true
    # Окно закрыто: клавиши снова идут оболочке.
    type_line "help"
    wait_for "\[shell\] commands: help" 20 || true
    # UDP и TCP: на этой машине отвечает маленький сервер (для системы в
    # виртуальной машине он виден по адресу шлюза 10.0.2.2).
    type_line "udp 10.0.2.2 $NET_PORT hello"
    wait_for "\[shell\] udp answer" 20 || true
    type_line "resolve domovoy.test 10.0.2.2 $NET_PORT"
    wait_for "\[shell\] domovoy.test is" 20 || true
    type_line "fetch 10.0.2.2 $NET_PORT"
    wait_for "\[shell\] tcp answer" 30 || true
    # Настройки: программа из готовых элементов интерфейса. Часовой пояс
    # меняется клавишей и кнопкой, вид часов — переключателем; клавиша q
    # закрывает окно.
    type_line "open settings"
    wait_for "\[screen\] window Settings opened" 40 || true
    monitor "sendkey equal"
    wait_for "time zone set to UTC+01:00" 20 || true
    monitor "mouse_move 100 -4" "mouse_button 1" "mouse_button 0"
    wait_for "time zone set to UTC+02:00" 20 || true
    monitor "mouse_move -12 68" "mouse_button 1" "mouse_button 0"
    wait_for "clock shows 12 hours" 20 || true
    # Возвращаем всё как было: настройки хранятся на диске, а он общий
    # для всех запусков проверки.
    monitor "mouse_move -88 -64" "sendkey minus" "sendkey minus" "sendkey h"
    wait_for "clock shows 24 hours" 20 || true
    wait_for "settings saved.*settings saved.*settings saved.*settings saved.*settings saved.*settings saved" 1 || true
    sleep 1
    monitor "sendkey q"
    wait_for "window Settings closed by its program" 20 || true
    sleep 1
    # Панель Domovoy AI спрашивает службу ИИ, чем та занята, и получает ответ.
    type_line "open assistant"
    wait_for "\[assistant\] ai service answered" 40 || true
    # Вопрос модели из панели: он идёт службе ИИ, от неё — программе,
    # которая говорит с моделью по сети; ответ возвращается в окно.
    type_line "hello from the panel"
    wait_for "\[assistant\] claude answered" 90 || true
    sleep 2
    # Длинный ответ листается клавишами.
    monitor "sendkey pgdn"
    wait_for "\[assistant\] answer: showing from line" 20 || true
    # Русская раскладка: Alt+Shift переключает её, Shift даёт заглавную букву.
    monitor "sendkey alt-shift"
    wait_for "\[screen\] keyboard layout: RU" 20 || true
    monitor "sendkey shift-g"
    type_line "hbdtn"
    wait_for "\[assistant\] claude answered.*Привет" 90 || true
    sleep 2
    monitor "sendkey alt-shift"
    wait_for "\[screen\] keyboard layout: EN" 20 || true
    monitor "sendkey esc"
    wait_for "window Domovoy AI closed by its program" 20 || true
    # Режим «только локально»: переключатель в настройках запрещает ИИ сеть.
    # Вопросы после этого никуда не уходят — ни из оболочки, ни из панели.
    type_line "open settings"
    sleep 4
    monitor "sendkey n"
    wait_for "\[shell\] local-only mode is on" 20 || true
    monitor "sendkey q"
    sleep 3
    type_line "askat 10.0.2.2 $((NET_PORT + 2)) api.domovoy.test hello model"
    wait_for "\[shell\] claude: local-only mode is on" 30 || true
    type_line "open assistant"
    sleep 5
    type_line "is anyone there"
    wait_for "\[assistant\] claude did not answer: Local-only" 30 || true
    sleep 1
    monitor "sendkey esc"
    sleep 3
    # Возвращаем сеть, затем так же выключаем и включаем подсказки ядру.
    type_line "open settings"
    sleep 4
    monitor "sendkey n"
    wait_for "\[shell\] local-only mode is off" 20 || true
    monitor "sendkey p"
    wait_for "ai permissions: network allowed, hints off" 20 || true
    sleep 1
    monitor "sendkey q"
    sleep 3
    # Подсказки запрещены: служба ИИ попробует ускорить новую программу, но
    # ядро откажет ей и посчитает отказ.
    type_line "run hello"
    wait_for "\[kernel\] ai hints are off" 20 || true
    sleep 3
    type_line "open settings"
    sleep 4
    monitor "sendkey p"
    wait_for "\[kernel\] ai hints are allowed again" 20 || true
    monitor "sendkey q"
    sleep 3
    # Ключ стираем, чтобы следующая проверка началась с чистого диска.
    # Без ключа панель объясняет, что его надо сохранить.
    type_line "write claude.key"
    wait_for "\[shell\] saved claude.key (0 bytes)" 30 || true
    sleep 1
    # Сторож: служба ИИ «зависает», система работает дальше, а ядро через
    # несколько секунд перезапускает службу.
    type_line "stall"
    wait_for "\[ai\] asked to stall" 20 || true
    type_line "run hello"
    wait_for "ai service stopped answering, restarted" 30 || true
    sleep 2
    # Журнал прозрачности ИИ лежит на зашифрованном диске: перезапущенная
    # служба прочитала прежние записи, а оболочка показывает начало файла.
    wait_for "\[ai\] journal: [1-9][0-9]* earlier records" 20 || true
    type_line "cat ai.log"
    wait_for "\[shell\] ai.log: " 20 || true
    # Окно закрыто, его программа завершилась: память окна тоже возвращена.
    type_line "mem"
    sleep 1
    # Меню «Пуск»: кнопка на панели задач открывает его, щелчок по программе
    # запускает её. Программа затем завершается, не закрыв окно, и служба
    # экрана убирает окно сама.
    monitor "mouse_move -101 52" "mouse_move -101 52" "mouse_move -101 52" "mouse_move -101 52" "mouse_move -101 52" \
        "mouse_move -101 52" "mouse_move -101 52" "mouse_move -101 52" "mouse_move -101 52" "mouse_move -101 52" \
        "mouse_button 1" "mouse_button 0"
    wait_for "start menu opened" 20 || true
    monitor "mouse_move 74 -94" "mouse_move 74 -94" "mouse_button 1" "mouse_button 0"
    wait_for "start menu: opening About" 20 || true
    wait_for "window About opened.*window About opened" 1 || true
    sleep 3
    monitor "sendkey q"
    wait_for "its program is gone" 20 || true
    # Быстрые настройки: щелчок по часам открывает панель, переключатель в
    # ней меняет вид часов (и обратно), второй щелчок по часам закрывает.
    # Указатель сначала уходит в правый нижний угол экрана: дальше он не идёт.
    monitor "mouse_move 127 127" "mouse_move 127 127" "mouse_move 127 127" "mouse_move 127 127" \
        "mouse_move 127 127" "mouse_move 127 127" "mouse_move 127 127" "mouse_move 127 127" \
        "mouse_move 127 127" "mouse_move 127 127" "mouse_move 127 127" "mouse_move 127 127" \
        "mouse_move -60 -40" "mouse_button 1" "mouse_button 0"
    wait_for "quick settings opened" 20 || true
    monitor "mouse_move -3 -123" "mouse_button 1" "mouse_button 0"
    sleep 1
    monitor "mouse_button 1" "mouse_button 0"
    sleep 1
    monitor "mouse_move 3 123" "mouse_button 1" "mouse_button 0"
    wait_for "quick settings closed" 20 || true
    # Выключение из меню «Пуск»: первый щелчок по кнопке спрашивает, второй
    # выключает. Виртуальная машина должна завершиться сама.
    monitor "mouse_move -107 0" "mouse_move -107 0" "mouse_move -107 0" "mouse_move -107 0" "mouse_move -107 0" \
        "mouse_move -107 0" "mouse_move -107 0" "mouse_move -107 0" "mouse_move -107 0" "mouse_move -107 0" \
        "mouse_move -107 0" "mouse_button 1" "mouse_button 0"
    sleep 1
    monitor "mouse_move 108 -20" "mouse_move 108 -20" "mouse_move 108 -20" "mouse_move 108 -20" \
        "mouse_button 1" "mouse_button 0" "mouse_button 1" "mouse_button 0"
    wait_for "power off requested" 20 || true
    powered_off=0
    for _ in $(seq 1 20); do
        if ! kill -0 "$QEMU" 2>/dev/null; then
            powered_off=1
            break
        fi
        sleep 0.5
    done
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
    "\[screen\] desktop ready"
    "\[terminal\] ready, [0-9]* columns"
    "\[screen\] window Terminal opened"
    "\[keyboard\] ready, waiting for keys and mouse"
    "\[shell\] started about from disk"
    "\[screen\] window About opened, 360x196"
    "\[about\] key k"
    "\[screen\] active window: Terminal"
    "\[screen\] active window: About"
    "\[screen\] window Terminal resized to 1256x656"
    "\[screen\] window Terminal resized to 1186x624"
    "\[screen\] window Terminal minimized"
    "\[shell\] udp answer, 10 bytes: echo hello"
    "\[connector\] ready, secure connections use TLS 1.3"
    "\[shell\] tls answer: HTTP/1.0 200 OK"
    "\[shell\] tls failed at step 2 (other.test)"
    "\[shell\] tls failed at step 2 (old.domovoy.test)"
    "\[connector\] clock received, certificate dates are checked"
    "\[shell\] no access key on disk"
    "\[shell\] claude refused: 401: authentication_error: invalid x-api-key"
    "\[shell\] claude answered, 1[0-9]* bytes"
    "\[shell\] claude: Domovoy heard: hello model. Quote: \"ok\"."
    "\[shell\] claude: \.\.\..*The END"
    "\[shell\] domovoy.test is 93.184.216.34"
    "\[shell\] tcp answer, 3530 bytes: HTTP/1.0 200 OK"
    "\[ai\] ready, model: built-in rules"
    "\[assistant\] ai service answered"
    "\[shell\] model service configured, access key found"
    "\[assistant\] question sent to the ai service"
    "\[assistant\] claude answered, 1[0-9]* bytes: Domovoy heard: hello from the panel"
    "\[screen\] keyboard layout: RU"
    "\[assistant\] question sent to the ai service, 2 earlier turns with it"
    "\[assistant\] claude answered, 1[0-9]* bytes: Domovoy heard: Привет after 2 turns, first: hello from the panel"
    "\[screen\] keyboard layout: EN"
    "\[shell\] local-only mode is on"
    "\[shell\] claude: local-only mode is on, nothing was sent"
    "\[assistant\] claude did not answer: Local-only mode is on"
    "\[shell\] local-only mode is off"
    "\[screen\] ai permissions: network allowed, hints off"
    "\[kernel\] ai hints are off: the kernel refuses them"
    "\[kernel\] ai hints are allowed again, [1-9][0-9]* refused while they were off"
    "\[assistant\] answer: showing from line 8 of [0-9]*"
    "\[kernel\] ai service stopped answering, restarted"
    "\[ai\] journal: [1-9][0-9]* earlier records read from disk"
    "\[shell\] ai.log: 20[0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9:]* UTC [a-z]* "
    "\[screen\] quick settings opened"
    "\[screen\] quick settings closed"
    "\[screen\] window Terminal resized to 986x524"
    "\[screen\] time zone set to UTC+01:00"
    "\[screen\] time zone set to UTC+02:00"
    "\[screen\] clock shows 12 hours"
    "\[screen\] window About may not change settings"
    "\[screen\] time zone set to UTC+00:00"
    "\[screen\] clock shows 24 hours"
    "\[shell\] settings saved"
    "\[screen\] window Settings closed by its program"
    "\[screen\] window Terminal restored"
    "\[screen\] window About placed at 7[0-9][0-9], 2[0-9][0-9]"
    "\[screen\] window About closed"
    "\[about\] window closed, exiting"
    "task 'about' exited with code 0"
    "\[shell\] commands: help, ls"
    "\[shell\] started hello 90 times out of 90"
    "\[ok\] power: ACPI power off through port"
    "\[clock\] clock read: 20[0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9:]* UTC"
    "\[kernel\] power off requested by 'screen'"
    "\[screen\] start menu opened"
    "\[screen\] start menu: opening About"
    "\[about\] quitting and leaving the window behind"
    "\[screen\] window About removed, its program is gone"
    "\[pci\] port outside the granted range: denied"
    "\[pci\] [0-9]* devices found"
    "\[shell\]   hello ([0-9]* bytes)"
    "\[shell\] saved memo (9 bytes), encrypted on disk"
    "\[shell\] memo: kept safe"
    "\[shell\] started hello from disk"
    "\[hello\] hello from a program loaded from the encrypted disk"
    "\[hello\] my rights: none, as expected"
    "\[linux\] ready, Linux programs run as guests without kernel rights"
    "\[shell\] started the Linux program lhello from disk"
    "\[linux\] lhello: Hello from a Linux program, started as lhello"
    "\[linux\] lhello: system: Linux on x86_64"
    "\[linux\] lhello: memory: heap sum 1578586, fresh map zero bytes 65536"
    "\[linux\] lhello: unknown call refused politely"
    "\[kernel\] task 'lhello' exited with code 7"
    "\[linux\] lclib: Hello from C with libc on Linux, started as lclib"
    "\[linux\] lclib: malloc works, sum of a megabyte of threes is 3145728"
    "\[linux\] lclib: one third is 0.333333, thread counter is 42"
    "\[linux\] lclib: sorted by length: a is work compatibility"
    "\[linux\] lclib: no files yet: No such file or directory"
    "\[kernel\] task 'lclib' exited with code 0"
    "\[linux\] lhellox: now touching memory that is not mine"
    "\[kernel\] task 'lhellox' killed: "
    "\[linux\] lhellox was stopped by the system"
    "task 'hello' exited with code 0"
    "\[net\] address 10.0.2.15 given by the network, gateway 10.0.2.2"
    "\[net\] 10.0.2.2 answered ping, the network works"
    "\[shell\] 10.0.2.2 answered in under [0-9]* ms"
    "\[disk\] virtio disk ready"
    "\[files\] file boots: this is boot [0-9]* of this volume"
    "\[files\] file note.txt: 900 bytes .*through encryption"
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

# Память до и после 90 запусков программы, а затем после открытия и закрытия
# окна должна совпадать с точностью до мелочей.
readarray -t memory < <(grep -a "memory in use" "$LOG" | grep -o "[0-9]* KiB" | grep -o "[0-9]*")
if [ "${#memory[@]}" -lt 3 ] || [ "$((memory[1] - memory[0]))" -gt 256 ] || [ "$((memory[2] - memory[1]))" -gt 256 ]; then
    echo "Память не вернулась после запусков программы: ${memory[*]} КиБ." >&2
    missing=1
fi

# Текст файла не должен встречаться в образе диска: на диск идёт только шифртекст.
if grep -aq "DOMOVOY SECRET NOTE\|kept safe\|loaded from the encrypted disk" "$DISK"; then
    echo "В образе диска найден незашифрованный текст файла." >&2
    missing=1
fi

if [ "$booted" -eq 1 ] && [ "${powered_off:-0}" -ne 1 ]; then
    echo "Виртуальная машина не выключилась по кнопке в меню." >&2
    missing=1
fi

if [ "$booted" -eq 1 ] && [ "$missing" -eq 0 ]; then
    echo "Проверка пройдена: ядро загрузилось, самопроверка и драйверы работают."
else
    echo "Проверка не пройдена." >&2
    exit 1
fi
