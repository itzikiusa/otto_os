# Otto for scripts in bash and zsh.

if [ -n "$ZSH_VERSION" ]; then
  zmodload zsh/parameter 2>/dev/null
  unsetopt bg_nice
  __pm_line() {
    local at
    for at in "${funcfiletrace[@]}"; do
      case $at in *script.sh:*) printf '%s' "${at##*:}"; return ;; esac
    done
  }
else
  __pm_line() {
    local at
    for ((at = 1; at < ${#BASH_SOURCE[@]}; at++)); do
      case ${BASH_SOURCE[at]} in *script.sh) printf '%s' "${BASH_LINENO[at - 1]}"; return ;; esac
    done
  }
fi

__pm_call() {
  local tag text
  printf '%s\0' "$#" "$@" >&8 || return 2
  IFS= read -r -d '' tag <&9 || return 2
  IFS= read -r -d '' text <&9 || return 2
  case $tag in
    s) printf '%s\n' "$text" ;;
    f) /bin/cat "$text" ;;
    n) return 1 ;;
    o) return 0 ;;
    *)
      printf '%s\0' 3 fail "$(__pm_line)" "$text" >&8
      exit 1
      ;;
  esac
}

pm_method_get() { __pm_call request.method; }
pm_method_set() { __pm_call request.method "$1"; }
pm_url_get() { __pm_call request.url; }
pm_url_set() { __pm_call request.url "$1"; }
pm_body_get() { __pm_call request.body; }
pm_body_set() { __pm_call request.body "$1"; }
pm_header_get() { __pm_call request.header.get "$1"; }
pm_header_set() { __pm_call request.header.upsert "$1" "$2"; }
pm_header_add() { __pm_call request.header.add "$1" "$2"; }
pm_header_remove() { __pm_call request.header.remove "$1"; }
pm_var_get() { __pm_call var.get "$1"; }
pm_var_set() { __pm_call var.set "$1" "$2"; }
pm_var_unset() { __pm_call var.unset "$1"; }
pm_var_has() { __pm_call var.has "$1" >/dev/null; }
pm_response_code() { __pm_call response.code; }
pm_response_status() { __pm_call response.status; }
pm_response_time() { __pm_call response.time; }
pm_response_header() { __pm_call response.header "$1"; }
pm_response_text() { __pm_call response.text; }
pm_response_json() { __pm_call response.json "$1"; }
pm_jwt_sign() { __pm_call jwt "$@"; }
pm_hmac_sha256() { __pm_call hmac "$@"; }
pm_log() { printf '%s\n' "$*"; }
pm_test() {
  local name=$1 said code
  shift
  if said=$("$@" 2>&1); then
    __pm_call test "$name"
  else
    code=$?
    __pm_call test "$name" "${said:-“$*” ended with code $code}"
  fi
}
