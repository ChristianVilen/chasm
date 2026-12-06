/*
 * Floods a terminal for scripts/soak: numbered lines in bursts, with
 * colour, wide and long lines mixed in, and the count of lines written
 * in a heartbeat file every 1000 lines.
 *
 * Usage: soak-flood NAME HEARTBEAT BURST PAUSE_MS
 *
 * scripts/soak compiles it into its work directory, so the process's
 * executable lies there and the soak can tell it apart from every other
 * process.
 */
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

int main(int argc, char **argv) {
  if (argc != 5) {
    fprintf(stderr, "usage: soak-flood NAME HEARTBEAT BURST PAUSE_MS\n");
    return 2;
  }
  const char *name = argv[1];
  const char *heartbeat = argv[2];
  long burst = atol(argv[3]);
  long pause_ms = atol(argv[4]);
  char tmp[4096];
  snprintf(tmp, sizeof tmp, "%s.tmp", heartbeat);
  setvbuf(stdout, NULL, _IOFBF, 1 << 16);
  for (unsigned long n = 1;; n++) {
    switch (n % 50) {
    case 7:
      printf("\033[1;3%lum%s %08lu colour\033[0m\n", n % 8, name, n);
      break;
    case 19:
      printf("%s %08lu wide: 漢字かなカナ 🙂🙂 ünïcödé\n", name, n);
      break;
    case 31:
      printf("%s %08lu long:", name, n);
      for (int i = 0; i < 40; i++)
        printf(" segment-%02d", i);
      printf("\n");
      break;
    default:
      printf("%s %08lu the quick brown fox jumps over the lazy dog\n", name, n);
    }
    if (n % 1000 == 0) {
      FILE *f = fopen(tmp, "w");
      if (f) {
        fprintf(f, "%lu\n", n);
        fclose(f);
        rename(tmp, heartbeat);
      }
    }
    if (burst > 0 && n % (unsigned long)burst == 0) {
      /* The terminal is gone: stop rather than spin. */
      if (fflush(stdout) != 0 || ferror(stdout))
        return 1;
      struct timespec pause = {pause_ms / 1000, (pause_ms % 1000) * 1000000L};
      nanosleep(&pause, NULL);
    }
  }
}
