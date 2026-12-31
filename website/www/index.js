// www.kalkidb.com leads to the same page at kalkidb.com.
export default {
  fetch(request) {
    const { pathname, search } = new URL(request.url);
    return Response.redirect(`https://kalkidb.com${pathname}${search}`, 301);
  },
};
