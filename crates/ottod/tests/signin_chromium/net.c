// The outside world of one test daemon, put in front of the system's functions
// with DYLD_INSERT_LIBRARIES (signin_chromium.rs). The daemon itself is the
// product, unchanged: it resolves, vets and pins every address as always.
//
// * The names in OTTO_E2E_NAMES resolve to one public address, and a connection
//   to it lands on OTTO_E2E_HTTPS_PORT of this Mac.
// * Every other name does not exist and every other address is unreachable, so
//   nothing can leave the Mac.
// * The test's own certificate authority (OTTO_E2E_CA, DER) counts as one more
//   root. The system still evaluates the certificate.
#include <Security/Security.h>
#include <arpa/inet.h>
#include <errno.h>
#include <netdb.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>

#define INTERPOSE(ours, theirs)                                                \
  __attribute__((used)) static const struct {                                  \
    const void *o, *t;                                                         \
  } interpose_##theirs __attribute__((section("__DATA,__interpose"))) = {      \
      (const void *)&ours, (const void *)&theirs};

// Public, so the outbound guard has nothing against it.
static const char *PUBLIC = "192.0.3.1";

static int known(const char *name) {
  const char *names = getenv("OTTO_E2E_NAMES");
  size_t n = strlen(name);
  for (const char *p = names; p && *p;) {
    size_t len = strcspn(p, ",");
    if (len == n && strncasecmp(p, name, n) == 0) return 1;
    p += len + (p[len] == ',');
  }
  return 0;
}

static int our_getaddrinfo(const char *name, const char *service,
                           const struct addrinfo *hints,
                           struct addrinfo **found) {
  unsigned char ip[16];
  if (!name || !strcasecmp(name, "localhost") ||
      inet_pton(AF_INET, name, ip) == 1 || inet_pton(AF_INET6, name, ip) == 1)
    return getaddrinfo(name, service, hints, found);
  if (!known(name) || (hints && hints->ai_family == AF_INET6))
    return EAI_NONAME;
  return getaddrinfo(PUBLIC, service, hints, found);
}
INTERPOSE(our_getaddrinfo, getaddrinfo)

static int our_connect(int fd, const struct sockaddr *to, socklen_t len) {
  if (to && to->sa_family == AF_INET) {
    struct sockaddr_in in = *(const struct sockaddr_in *)to;
    if ((ntohl(in.sin_addr.s_addr) >> 24) == 127) return connect(fd, to, len);
    if (in.sin_addr.s_addr == inet_addr(PUBLIC) && ntohs(in.sin_port) == 443) {
      in.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
      in.sin_port = htons((unsigned short)atoi(getenv("OTTO_E2E_HTTPS_PORT")));
      return connect(fd, (struct sockaddr *)&in, sizeof in);
    }
    errno = EHOSTUNREACH;
    return -1;
  }
  if (to && to->sa_family == AF_INET6 &&
      !IN6_IS_ADDR_LOOPBACK(&((const struct sockaddr_in6 *)to)->sin6_addr)) {
    errno = EHOSTUNREACH;
    return -1;
  }
  return connect(fd, to, len);
}
INTERPOSE(our_connect, connect)

static bool our_evaluate(SecTrustRef trust, CFErrorRef *error) {
  unsigned char der[8192];
  FILE *f = fopen(getenv("OTTO_E2E_CA"), "rb");
  size_t n = f ? fread(der, 1, sizeof der, f) : 0;
  if (f) fclose(f);
  CFDataRef data = CFDataCreate(NULL, der, (CFIndex)n);
  SecCertificateRef ca = SecCertificateCreateWithData(NULL, data);
  if (ca) {
    CFArrayRef roots =
        CFArrayCreate(NULL, (const void **)&ca, 1, &kCFTypeArrayCallBacks);
    SecTrustSetAnchorCertificates(trust, roots);
    SecTrustSetAnchorCertificatesOnly(trust, false);
    CFRelease(roots);
    CFRelease(ca);
  }
  CFRelease(data);
  return SecTrustEvaluateWithError(trust, error);
}
INTERPOSE(our_evaluate, SecTrustEvaluateWithError)
