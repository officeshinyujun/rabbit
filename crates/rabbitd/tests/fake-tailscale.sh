#!/bin/sh
# Stands in for `tailscale`: keeps the serve config in files beside itself and
# logs every call. Flag files: down, nohttps, consent; funnel-<port>.
dir=$(dirname "$0")
echo "$*" >> "$dir/args.log"
name=mac.tail1a2b.ts.net
case "$1" in
status)
    if [ -e "$dir/down" ]; then echo '{"BackendState":"Stopped"}'; exit 0; fi
    certs="[\"$name\"]"
    [ -e "$dir/nohttps" ] && certs=null
    printf '{"BackendState":"Running","Self":{"DNSName":"%s."},"CertDomains":%s}\n' "$name" "$certs"
    ;;
serve)
    shift
    if [ "$1" = status ]; then
        tcp= web= funnel=
        for f in "$dir"/port-*; do
            [ -e "$f" ] || continue
            p=${f##*-}
            tcp="$tcp${tcp:+,}\"$p\":{\"HTTPS\":true}"
            web="$web${web:+,}\"$name:$p\":{\"Handlers\":{\"/\":{\"Proxy\":\"$(cat "$f")\"}}}"
        done
        for f in "$dir"/funnel-*; do
            [ -e "$f" ] || continue
            funnel="$funnel${funnel:+,}\"$name:${f##*-}\":true"
        done
        printf '{"TCP":{%s},"Web":{%s},"AllowFunnel":{%s}}\n' "$tcp" "$web" "$funnel"
    elif [ "$1" = --bg ]; then
        if [ -e "$dir/consent" ]; then
            echo "To enable, visit: https://login.tailscale.com/f/serve?node=abc"
            exit 1
        fi
        printf '%s' "$3" > "$dir/port-${2#--https=}"
    elif [ "$2 $3" = "--set-path=/ off" ]; then
        rm "$dir/port-${1#--https=}"
    else
        exit 2
    fi
    ;;
*)
    exit 2
    ;;
esac
