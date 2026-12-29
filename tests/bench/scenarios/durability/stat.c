#define _GNU_SOURCE
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
static double now(){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return t.tv_sec*1e6+t.tv_nsec/1e3;}
static long wr(){FILE*f=fopen("/proc/diskstats","r");char l[400];long v=0;while(fgets(l,400,f)){char n[40];long a[8];if(sscanf(l,"%*d %*d %39s %ld %ld %ld %ld %ld",n,a,a+1,a+2,a+3,a+4)==6&&!strcmp(n,"vda"))v=a[4];}fclose(f);return v;}
int main(int c,char**v){int n=4000;char p[300],b[312];memset(b,1,312);
 for(int r=0;r<3;r++)for(int m=0;m<3;m++){snprintf(p,300,"%s/statprobe",v[1]);unlink(p);int f=open(p,O_RDWR|O_CREAT,0600);fallocate(f,0,0,4<<20);fsync(f);sync();
 long w=wr();double t=now();struct stat s;struct statx x;for(int i=0;i<n;i++){pwrite(f,b,312,i*312L);fdatasync(f);if(m==1)fstat(f,&s);if(m==2)statx(f,"",AT_EMPTY_PATH,STATX_NLINK,&x);}
 printf("%s: %.1f us per write+fdatasync, %.2f device writes each\n",m==0?"no stat          ":m==1?"fstat            ":"statx(NLINK only)",(now()-t)/n,(double)(wr()-w)/n);close(f);unlink(p);}}
