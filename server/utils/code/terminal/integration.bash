# Intégration shell du terminal intégré d'Hector Code — bash (Git Bash, Linux, macOS)
# (docs/contrat-terminal.md §2.5). Copié par le serveur dans <données>/terminal/ et lancé par
# « bash --rcfile <fichier> -i » : la configuration de l'utilisateur est lue d'abord, puis les
# marqueurs sont posés sans retirer son invite (PS1 et PROMPT_COMMAND sont enveloppés).
#
# Marqueurs émis :
#   ESC ] 133;D;<code> BEL     fin de la commande précédente (rien au premier affichage)
#   ESC ] 7;file://<hôte>/<chemin> BEL   dossier courant
#   ESC ] 133;A BEL / 133;B BEL          début / fin de l'invite (autour de PS1)
#   ESC ] 633;E;<ligne> BEL    ligne de commande (historique), échappée \xHH
#   ESC ] 133;C BEL            la commande démarre (PS0)

if [ -z "${__HECTOR_TERMINAL:-}" ]; then
__HECTOR_TERMINAL=1

# Configuration de l'utilisateur : celle d'un shell de connexion quand le serveur le demande
# (Git Bash, macOS), sinon ~/.bashrc.
if [ "${HECTOR_SHELL_LOGIN:-}" = "1" ]; then
  unset HECTOR_SHELL_LOGIN
  [ -r /etc/profile ] && . /etc/profile
  if [ -r ~/.bash_profile ]; then . ~/.bash_profile
  elif [ -r ~/.bash_login ]; then . ~/.bash_login
  elif [ -r ~/.profile ]; then . ~/.profile
  fi
else
  unset HECTOR_SHELL_LOGIN
  [ -r ~/.bashrc ] && . ~/.bashrc
fi

# Caractères de contrôle, « \ » et « ; » codés en \xHH (la ligne tient dans un seul OSC).
__hector_escape() {
  local s="$1" out="" c i
  for (( i = 0; i < ${#s}; i++ )); do
    c="${s:i:1}"
    case "$c" in
      '\' | ';' | [[:cntrl:]]) printf -v c '\\x%02x' "'$c" ;;
    esac
    out+="$c"
  done
  printf '%s' "$out"
}

# Chemin du dossier courant pour OSC 7 (dans __hector_path) : lecteur Windows sous Git Bash
# (/c/x → C:/x ; autres montages par cygpath).
__hector_cwd() {
  local p="$PWD"
  if [ -n "${MSYSTEM:-}" ]; then
    if [[ "$p" =~ ^/([a-zA-Z])(/.*)?$ ]]; then
      p="${BASH_REMATCH[1]^^}:${BASH_REMATCH[2]:-/}"
    elif command -v cygpath >/dev/null 2>&1; then
      p="$(cygpath -m "$p" 2>/dev/null || printf '%s' "$p")"
    fi
  fi
  p="${p//%/%25}"
  p="${p// /%20}"
  p="${p//#/%23}"
  p="${p//\?/%3F}"
  [ "${p:0:1}" = "/" ] || p="/$p"
  __hector_path="$p"
}

__hector_started=
__hector_last_hist=

# Début de PROMPT_COMMAND : fin de la commande précédente et dossier courant, avant tout le
# reste ; $? est rendu à la suite (PROMPT_COMMAND de l'utilisateur).
__hector_prompt_start() {
  local ec=$?
  if [ -n "$__hector_started" ]; then
    printf '\e]133;D;%s\a' "$ec"
  fi
  __hector_started=1
  __hector_cwd
  printf '\e]7;file://%s%s\a' "${HOSTNAME:-localhost}" "$__hector_path"
  __hector_last_hist="$(HISTTIMEFORMAT= builtin history 1 2>/dev/null)"
  return $ec
}

# Fin de PROMPT_COMMAND : PS1 encadré par 133;A et 133;B (de nouveau s'il a été reconstruit).
__hector_wrap_ps1() {
  local ec=$?
  case "$PS1" in
    *'\e]133;A\a'*) ;;
    *) PS1='\[\e]133;A\a\]'"$PS1"'\[\e]133;B\a\]' ;;
  esac
  return $ec
}

# PS0 (affiché après la lecture d'une commande, avant son exécution) : ligne et 133;C.
__hector_ps0() {
  local h
  h="$(HISTTIMEFORMAT= builtin history 1 2>/dev/null)"
  if [ -n "$h" ] && [ "$h" != "$__hector_last_hist" ] && [[ "$h" =~ ^[[:space:]]*[0-9]+[*]?[[:space:]]+(.*)$ ]]; then
    printf '\e]633;E;%s\a' "$(__hector_escape "${BASH_REMATCH[1]}")"
  fi
  printf '\e]133;C\a'
}

if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]]; then
  PROMPT_COMMAND=(__hector_prompt_start "${PROMPT_COMMAND[@]}" __hector_wrap_ps1)
else
  PROMPT_COMMAND=$'__hector_prompt_start\n'"${PROMPT_COMMAND:-}"$'\n__hector_wrap_ps1'
fi
PS0='$(__hector_ps0)'"${PS0:-}"

fi
