#!/usr/bin/env bash
# Download + unpack the road-usa.mtx benchmark graph on every host (in parallel).
source "$(dirname "$0")/common.sh"

for h in "${HOSTS[@]}"; do
    (
        rsh "$h" "cd $REMOTE_DIR && \
            if [ ! -s $GRAPH_FILE ]; then \
                echo '[$h] downloading...'; \
                (curl -fL -o graph.bz2 '$GRAPH_URL' || wget -qO graph.bz2 '$GRAPH_URL'); \
                echo '[$h] unpacking...'; \
                bunzip2 -f graph.bz2 && mv graph $GRAPH_FILE; \
            fi; \
            echo -n \"[$h] \"; ls -lh $GRAPH_FILE | awk '{print \$5, \$9}'; \
            echo -n \"[$h] header: \"; grep -m1 -v '^%' $GRAPH_FILE"
    ) &
done
wait
echo "all hosts ready"
