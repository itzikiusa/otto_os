export async function login(ctx, next) {
  if (ctx.get('Authorization') !== 'Bearer letmein') {
    ctx.set('WWW-Authenticate', 'Bearer');
    ctx.throw(401, 'login needed');
  }
  await next();
}

export const apiKey = async (ctx, next) => {
  if (ctx.headers['x-api-key'] !== 'letmein') {
    ctx.status = 401;
    ctx.body = { error: 'key needed' };
    return;
  }
  await next();
};
