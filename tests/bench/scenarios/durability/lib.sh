W=/home/user/w
for r in 1 2 3 4 5; do for t in 1 4; do for v in old new newfix; do b=li-new; p=; [ $v = old ] && b=li-old; [ $v = newfix ] && p=$W/nostat.so
rm -rf $W/ld; mkdir $W/ld; ./$b $W/ld/db load 4 4 0 200000 0 >/dev/null; sync
echo "$v threads=$t $(LD_PRELOAD=$p ./$b $W/ld/db insert $t $t 2 200000 1)"; done; done; done
rm -rf $W/ld
