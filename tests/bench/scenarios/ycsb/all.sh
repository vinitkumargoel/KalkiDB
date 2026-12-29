cd /opt/b
for r in 1 2 3; do
  o="kalkidb mongodb"; [ $r = 2 ] && o="mongodb kalkidb"
  for d in $o; do python3 ycsb.py one.jsonl $r $d 0 1-3 64 0 abcfd,e 10; done
  for d in $o; do python3 ycsb.py two.jsonl $r $d 0,1 2,3 64 0 abcfd,e 10; done
  for d in $o; do python3 ycsb.py fixed.jsonl $r $d 0,1 2,3 64 10000 abcfd 10; python3 ycsb.py fixed.jsonl $r $d 0,1 2,3 64 2000 e 10; done
done; echo ALLDONE
