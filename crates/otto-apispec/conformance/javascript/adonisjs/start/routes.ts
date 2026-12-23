import router from '@adonisjs/core/services/router'

import { controllers } from '#generated/controllers'
import { middleware } from '#start/kernel'

const LazyMembers = () => import('#controllers/members_controller')

// Holds for every :id below.
router.where('id', router.matchers.number())

router.get('/', () => {
  return { hello: 'world' }
})
router.get('healthz', () => 'ok')

router
  .group(() => {
    router
      .resource('plots', controllers.Plots)
      .apiOnly()
      .use(['store', 'destroy'], middleware.auth())
    router.put('plots/:id/photo', [controllers.Plots, 'photo']).as('plots.photo')
    router.resource('plots.crops', controllers.Crops)
    router.shallowResource('beds.crops', controllers.Crops).except(['create', 'edit'])
    router.resource('members', LazyMembers).only(['index', 'show', 'destroy']).params({ members: 'member' })
    router.group(() => {
      router.get('today', () => ({ day: 1 })).as('staff.today')
      router.delete('cache/:region', ({ response }) => response.noContent()).as('staff.cache')
    }).prefix('/staff').use(middleware.key())
  })
  .prefix('/api/v1')
  .as('api')

router.post('/newsletter/subscriptions', [controllers.Newsletter])

router.get('/news/:id?', ({ params }) => ({ id: params.id ?? 'all' }))
router.get('/pairs/:left/:right', ({ params }) => params)
router.get('/docs/:category/*', ({ params }) => ({ category: params.category, rest: params['*'] }))
router
  .get('/years/:year', ({ params }) => ({ year: params.year }))
  .where('year', { match: /^[0-9]{4}$/, cast: (value) => Number(value) })
router.get('/chips/:chip', ({ params }) => ({ chip: params.chip })).where('chip', router.matchers.uuid())
router.get('/articles/:slug', ({ params }) => ({ slug: params.slug })).where('slug', router.matchers.slug())

router.query('/plots/search', async ({ request }) => ({ asked: request.body().tag }))
router.any('/reports', ({ request }) => ({ method: request.method() }))
router.route('/echo', ['POST', 'PUT'], ({ request }) => ({ method: request.method() }))
router.route('/probe', ['OPTIONS'], ({ response }) => response.noContent())

router.on('/old').redirectToPath('/', { status: 301 })
router.on('/start').redirect('api.plots.index')

router
  .get('/session', ({ request }) => ({
    theme: request.plainCookie('theme', { encoded: false }),
    trace: request.header('X-Trace-Id', 'none'),
  }))
  .use((ctx, next) => next())

router
  .group(() => {
    router.get('/rates', () => ({ rate: 3.5 }))
  })
  .domain('partners.example')
router
  .group(() => {
    router.get('/dashboard', ({ subdomains }) => ({ tenant: typeof subdomains.tenant }))
  })
  .domain(':tenant.allotment.example')

router.post(process.env.APP_HOOK_PATH!, ({ response }) => response.noContent())
router.get(process.env.FEED_PATH ?? '/feed.xml', () => ({ pong: true }))
for (const kind of ['tools', 'seeds']) {
  router.get(`/kinds/${kind}`, () => ({ kind }))
}
