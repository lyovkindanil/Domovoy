#!/usr/bin/env bash
# Собрать набор корневых сертификатов, которым Domovoy доверяет при связи
# с моделью по сети: assets/roots/roots.der, сертификаты DER подряд.
# Источник — хранилище сертификатов машины сборки (пакет ca-certificates,
# список Mozilla). Набор мал намеренно: программа связи пробует корни по
# одному, и памяти под них отведено 14 КБ, не больше 12 штук.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
STORE="${1:-/etc/ssl/certs}"
OUT="$ROOT/assets/roots/roots.der"
# Корни, к которым сходятся цепочки api.anthropic.com и крупных узлов.
NAMES=(
    GTS_Root_R4 GTS_Root_R1
    ISRG_Root_X1 ISRG_Root_X2
    DigiCert_Global_Root_G2 Amazon_Root_CA_1 USERTrust_ECC_Certification_Authority
)
: > "$OUT"
for name in "${NAMES[@]}"; do
    openssl x509 -in "$STORE/$name.pem" -outform DER >> "$OUT"
    openssl x509 -in "$STORE/$name.pem" -noout -subject -enddate | tr '\n' ' '
    echo
done
echo "$OUT: $(stat -c %s "$OUT") байтов, ${#NAMES[@]} корней"
