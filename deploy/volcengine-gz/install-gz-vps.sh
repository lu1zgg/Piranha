#!/usr/bin/env bash
# ==============================================================================
# Piranha Zero-WebUI Daemon Installer — Volcengine Guangzhou 4C4G Linux VPS
# Target OS: Ubuntu 22.04/24.04 LTS or Debian 12+
# Security Architecture:
#   1. Kernel-level `ipset` (`cn_ipv4`) + `iptables` (`INPUT` rule #1) drops
#      overseas SYN packets to TCP 39527 before user-space sees them, persisted
#      across reboots via `/etc/piranha/apply-cn-firewall.sh` + systemd.
#   2. User-space `piranha-server` enforces 4-byte `PRNH` magic gate (0-byte drop
#      on HTTP/TLS scanners), ephemeral X25519 AEAD, and Argon2id + IP lockout.
#   3. Preserves active SSH port prior to enabling UFW so operators are never
#      locked out.
# ==============================================================================
set -euo pipefail

PIRANHA_PORT="${PIRANHA_PORT:-39527}"
PIRANHA_USER="piranha"
PIRANHA_GROUP="piranha"
PIRANHA_DATA_DIR="/var/lib/piranha"
PIRANHA_ETC_DIR="/etc/piranha"
PIRANHA_BIN_DST="/usr/local/bin/piranha-server"
IPSET_NAME="cn_ipv4"
IPSET_TMP_NAME="cn_ipv4_tmp"
IPSET_RULES_FILE="${PIRANHA_ETC_DIR}/ipset-cn.rules"
FIREWALL_APPLY_SCRIPT="${PIRANHA_ETC_DIR}/apply-cn-firewall.sh"
IPTABLES_CHAIN="PIRANHA_CN_GUARD"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if [[ "${EUID}" -ne 0 ]]; then
    echo "[ERROR] 请使用 root 权限执行此安装脚本 (sudo bash install-gz-vps.sh)" >&2
    exit 1
fi

echo "[1/7] 配置系统时区为 Asia/Shanghai 并安装防火墙依赖..."
if command -v timedatectl >/dev/null 2>&1; then
    timedatectl set-timezone Asia/Shanghai || true
else
    ln -sf /usr/share/zoneinfo/Asia/Shanghai /etc/localtime
fi

export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    ipset \
    iptables \
    ufw

echo "[2/7] 创建低权限系统账户与数据目录..."
if ! getent group "${PIRANHA_GROUP}" >/dev/null 2>&1; then
    groupadd --system "${PIRANHA_GROUP}"
fi
if ! id -u "${PIRANHA_USER}" >/dev/null 2>&1; then
    useradd --system \
        --gid "${PIRANHA_GROUP}" \
        --home-dir "${PIRANHA_DATA_DIR}" \
        --no-create-home \
        --shell /usr/sbin/nologin \
        "${PIRANHA_USER}"
fi

install -d -m 0750 -o "${PIRANHA_USER}" -g "${PIRANHA_GROUP}" "${PIRANHA_DATA_DIR}"
install -d -m 0750 -o root -g "${PIRANHA_GROUP}" "${PIRANHA_ETC_DIR}"

echo "[3/7] 安装 piranha-server 二进制文件与安全环境变量..."
BIN_SRC="${PIRANHA_BIN_SRC:-}"
if [[ -z "${BIN_SRC}" ]]; then
    if [[ -x "${SCRIPT_DIR}/piranha-server" ]]; then
        BIN_SRC="${SCRIPT_DIR}/piranha-server"
    elif [[ -x "${SCRIPT_DIR}/../../target/release/piranha-server" ]]; then
        BIN_SRC="${SCRIPT_DIR}/../../target/release/piranha-server"
    fi
fi

if [[ -n "${BIN_SRC}" && -f "${BIN_SRC}" ]]; then
    install -m 0755 -o root -g root "${BIN_SRC}" "${PIRANHA_BIN_DST}"
    echo "      已安装二进制文件 -> ${PIRANHA_BIN_DST}"
elif [[ ! -x "${PIRANHA_BIN_DST}" ]]; then
    echo "[ERROR] 未找到 piranha-server 二进制文件，请先编译 release 或设置 PIRANHA_BIN_SRC" >&2
    exit 1
fi

ENV_FILE="${PIRANHA_ETC_DIR}/piranha-server.env"
if [[ -L "${ENV_FILE}" ]]; then
    echo "[ERROR] 凭据配置文件 ${ENV_FILE} 不允许为符号链接，请移除后重试" >&2
    exit 1
fi
if [[ ! -f "${ENV_FILE}" ]]; then
    INIT_PASS="$(LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c 16 || true)"
    if [[ "${#INIT_PASS}" -lt 16 ]]; then
        echo "[ERROR] 生成初始随机强口令失败" >&2
        exit 1
    fi
    umask 0027
    cat >"${ENV_FILE}" <<EOF
PIRANHA_BIND_ADDR=0.0.0.0:${PIRANHA_PORT}
PIRANHA_DB_PATH=${PIRANHA_DATA_DIR}/piranha-cloud.db
PIRANHA_NODE_NAME=广州火山云
PIRANHA_ADMIN_USER=admin
PIRANHA_ADMIN_PASS=${INIT_PASS}
EOF
    echo "      已生成初始凭据配置文件: ${ENV_FILE} (root:${PIRANHA_GROUP} 0640，请登录后及时通过 F4 控制台修改口令)"
fi
# 无论新建还是已存在，统一强制加固属主与权限 (L1)
chown root:"${PIRANHA_GROUP}" "${ENV_FILE}"
chmod 0640 "${ENV_FILE}"

echo "[4/7] 拉取中国大陆 IPv4 地址段并原子构建 ipset (${IPSET_NAME})..."
TMP_CIDR_FILE="$(mktemp)"
cleanup_tmp() {
    rm -f "${TMP_CIDR_FILE}"
}
trap cleanup_tmp EXIT

CN_SOURCES=(
    "https://www.ipdeny.com/ipblocks/data/countries/cn.zone"
    "https://raw.githubusercontent.com/17mon/china_ip_list/master/china_ip_list.txt"
)

DOWNLOAD_OK=0
for url in "${CN_SOURCES[@]}"; do
    if curl -fsSL --connect-timeout 10 --max-time 30 "${url}" -o "${TMP_CIDR_FILE}"; then
        VALID_COUNT="$(grep -Ec '^[0-9]{1,3}(\.[0-9]{1,3}){3}/[0-9]{1,2}$' "${TMP_CIDR_FILE}" || true)"
        if [[ "${VALID_COUNT}" -ge 1000 ]]; then
            DOWNLOAD_OK=1
            echo "      成功加载 ${VALID_COUNT} 条中国大陆 IPv4 CIDR (${url})"
            break
        fi
    fi
done

if [[ "${DOWNLOAD_OK}" -ne 1 ]]; then
    echo "[ERROR] 中国大陆 CIDR 列表下载或校验失败 (<1000 条)，为防止误封国内连接已中止防火墙变更" >&2
    exit 1
fi

ipset create "${IPSET_TMP_NAME}" hash:net family inet hashsize 4096 maxelem 65536 -exist
ipset flush "${IPSET_TMP_NAME}"

# 始终放行回环与内网网段，保障本地健康巡检及云内网运维不断连
for private_cidr in 127.0.0.0/8 10.0.0.0/8 172.16.0.0/12 192.168.0.0/16 100.64.0.0/10; do
    ipset add "${IPSET_TMP_NAME}" "${private_cidr}" -exist
done

grep -E '^[0-9]{1,3}(\.[0-9]{1,3}){3}/[0-9]{1,2}$' "${TMP_CIDR_FILE}" |
    awk -v setname="${IPSET_TMP_NAME}" '{ print "add " setname " " $1 " -exist" }' |
    ipset restore

ipset create "${IPSET_NAME}" hash:net family inet hashsize 4096 maxelem 65536 -exist
ipset swap "${IPSET_TMP_NAME}" "${IPSET_NAME}"
ipset destroy "${IPSET_TMP_NAME}"
ipset save "${IPSET_NAME}" >"${IPSET_RULES_FILE}"
chmod 0640 "${IPSET_RULES_FILE}"

echo "[5/7] 配置多端口SSH防锁死规则与持久化 iptables / UFW 境外流量内核级丢弃..."
declare -A SSH_PORTS_SET=()
add_ssh_port() {
    local p="$1"
    if [[ "${p}" =~ ^[0-9]+$ ]] && (( p >= 1 && p <= 65535 )); then
        SSH_PORTS_SET["${p}"]=1
    fi
}

# 1. 显式传入的 SSH_PORT 覆盖
if [[ -n "${SSH_PORT:-}" ]]; then
    add_ssh_port "${SSH_PORT}"
fi

# 2. 当前活跃 SSH 会话端口 ($SSH_CONNECTION 第 4 字段)
if [[ -n "${SSH_CONNECTION:-}" ]]; then
    ACTIVE_SSH_PORT="$(awk '{ print $4 }' <<<"${SSH_CONNECTION}" || true)"
    add_ssh_port "${ACTIVE_SSH_PORT}"
fi

# 3. sshd -T 解析出的全部 Port 监听配置
if command -v sshd >/dev/null 2>&1; then
    while IFS= read -r p; do
        add_ssh_port "${p}"
    done < <(sshd -T 2>/dev/null | awk '/^port / { print $2 }' || true)
fi

# 4. /etc/ssh/sshd_config 及 drop-in 目录中的全部 Port 指令
for cfg in /etc/ssh/sshd_config /etc/ssh/sshd_config.d/*.conf; do
    if [[ -f "${cfg}" ]]; then
        while IFS= read -r p; do
            add_ssh_port "${p}"
        done < <(awk 'tolower($1) == "port" && $2 ~ /^[0-9]+$/ { print $2 }' "${cfg}" || true)
    fi
done

# 5. 当前内核中 sshd 进程实际监听的全部 TCP 端口 (ss -tlnp)
if command -v ss >/dev/null 2>&1; then
    while IFS= read -r p; do
        add_ssh_port "${p}"
    done < <(ss -tlnp 2>/dev/null | awk '/sshd/ { split($4, a, ":"); print a[length(a)] }' || true)
fi

if [[ "${#SSH_PORTS_SET[@]}" -eq 0 ]]; then
    add_ssh_port 22
fi

SSH_PORTS_LIST=()
for p in "${!SSH_PORTS_SET[@]}"; do
    SSH_PORTS_LIST+=("${p}")
done
IFS=$'\n' SSH_PORTS_LIST=($(sort -n <<<"${SSH_PORTS_LIST[*]}"))
unset IFS

# 先放行全部检测到的 SSH 端口再启用 UFW，杜绝多监听端口锁死风险；39527 交由 INPUT 顶层 PIRANHA_CN_GUARD 精确接管
for p in "${SSH_PORTS_LIST[@]}"; do
    ufw allow "${p}/tcp" comment "SSH anti-lockout" >/dev/null
done
ufw delete allow "${PIRANHA_PORT}/tcp" >/dev/null 2>&1 || true
ufw --force enable >/dev/null

cat >"${FIREWALL_APPLY_SCRIPT}" <<EOF
#!/usr/bin/env bash
set -euo pipefail

# F5/M3: Unique generation-stamped chains + atomic INPUT jump swap so interrupted runs NEVER
# flush or delete an active referenced guard chain!
ipset restore -exist -f "${IPSET_RULES_FILE}"

GEN_TAG="\$(date +%H%M%S)_\$\$"
V4_NEW_CHAIN="PG4_\${GEN_TAG}"
iptables -N "\${V4_NEW_CHAIN}"
iptables -A "\${V4_NEW_CHAIN}" -i lo -j ACCEPT
iptables -A "\${V4_NEW_CHAIN}" -p tcp --dport "${PIRANHA_PORT}" -m set --match-set "${IPSET_NAME}" src -j ACCEPT
iptables -A "\${V4_NEW_CHAIN}" -p tcp --dport "${PIRANHA_PORT}" -j DROP

# Insert new populated chain at INPUT #1 FIRST; old jumps are removed ONLY AFTER it is live!
iptables -I INPUT 1 -p tcp --dport "${PIRANHA_PORT}" -j "\${V4_NEW_CHAIN}"

# Clean up any older Piranha IPv4 chains (never touching V4_NEW_CHAIN)
for old_chain in \$(iptables -S | awk '/^-N (PIRANHA_CN_GUARD|PG4_)/ {print \$2}'); do
    if [[ "\${old_chain}" == "\${V4_NEW_CHAIN}" ]]; then
        continue
    fi
    while iptables -C INPUT -p tcp --dport "${PIRANHA_PORT}" -j "\${old_chain}" 2>/dev/null; do
        iptables -D INPUT -p tcp --dport "${PIRANHA_PORT}" -j "\${old_chain}"
    done
    iptables -F "\${old_chain}" 2>/dev/null || true
    iptables -X "\${old_chain}" 2>/dev/null || true
done

# F5/M3: Fail closed when IPv6 is enabled in the kernel; identical unique-generation atomic swap.
IPV6_DISABLED="0"
if [[ -r /proc/sys/net/ipv6/conf/all/disable_ipv6 ]]; then
    IPV6_DISABLED="\$(cat /proc/sys/net/ipv6/conf/all/disable_ipv6)"
fi
if [[ "\${IPV6_DISABLED}" != "1" ]]; then
    if ! command -v ip6tables >/dev/null 2>&1; then
        echo "[ERROR] 内核已启用 IPv6 但未安装 ip6tables，拒绝在不保护 IPv6 的情况下启动防火墙！" >&2
        exit 1
    fi
    V6_NEW_CHAIN="PG6_\${GEN_TAG}"
    ip6tables -N "\${V6_NEW_CHAIN}"
    ip6tables -A "\${V6_NEW_CHAIN}" -i lo -p tcp --dport "${PIRANHA_PORT}" -j ACCEPT
    ip6tables -A "\${V6_NEW_CHAIN}" -p tcp --dport "${PIRANHA_PORT}" -j DROP

    ip6tables -I INPUT 1 -p tcp --dport "${PIRANHA_PORT}" -j "\${V6_NEW_CHAIN}"

    for old_chain in \$(ip6tables -S | awk '/^-N (PIRANHA_CN_GUARD|PG6_)/ {print \$2}'); do
        if [[ "\${old_chain}" == "\${V6_NEW_CHAIN}" ]]; then
            continue
        fi
        while ip6tables -C INPUT -p tcp --dport "${PIRANHA_PORT}" -j "\${old_chain}" 2>/dev/null; do
            ip6tables -D INPUT -p tcp --dport "${PIRANHA_PORT}" -j "\${old_chain}"
        done
        ip6tables -F "\${old_chain}" 2>/dev/null || true
        ip6tables -X "\${old_chain}" 2>/dev/null || true
    done
fi
EOF
chmod 0750 "${FIREWALL_APPLY_SCRIPT}"
"${FIREWALL_APPLY_SCRIPT}"

cat >/etc/systemd/system/piranha-ipset.service <<EOF
[Unit]
Description=Restore Piranha Mainland China IPv4 ipset & Kernel Guard (${IPSET_NAME})
After=ufw.service network-online.target
Before=piranha-server.service
Wants=ufw.service

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=${FIREWALL_APPLY_SCRIPT}

[Install]
WantedBy=multi-user.target
EOF

echo "[6/7] 安装并启用 systemd 守护服务..."
install -m 0644 "${SCRIPT_DIR}/piranha-server.service" /etc/systemd/system/piranha-server.service
systemctl daemon-reload
systemctl enable piranha-ipset.service >/dev/null
systemctl enable --now piranha-server.service

echo "[7/7] 部署完成！服务运行状态摘要："
systemctl status --no-pager -l piranha-server.service || true
echo "=============================================================================="
echo "Piranha 广州火山云节点已启动 (TCP ${PIRANHA_PORT} | SSH 端口 ${SSH_PORTS_LIST[*]} 已放行 | 境外非CN流量已内核级丢弃)"
echo "初始管理员凭据文件: ${ENV_FILE} (root:${PIRANHA_GROUP} 0640)"
echo "查看服务端 Ed25519 公钥指纹: journalctl -u piranha-server -n 20 --no-pager"
echo "=============================================================================="
