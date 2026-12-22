# Publish only exact installer-owned files; callers initialize `created`.
publish_owned_file() {
    local source=$1 target=$2 mode=$3 temporary
    if [[ -e $target || -L $target ]]; then
        [[ -f $target && ! -L $target && $(stat -c '%u:%g:%a' "$target") == "0:0:$mode" ]] &&
            cmp -s -- "$source" "$target" || {
                echo "Refusing to overwrite unexpected file: $target" >&2; return 1;
            }
        return 0
    fi
    temporary=$(mktemp "${target}.staged.XXXXXXXX") || return 1
    if ! install -m "$mode" -- "$source" "$temporary" || ! ln -- "$temporary" "$target"; then
        rm -f -- "$temporary"
        return 1
    fi
    created+=("$target")
    rm -f -- "$temporary"
}
