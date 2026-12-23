import type { HttpContext } from '@adonisjs/core/http'

export default class CropsController {
  async index({ params }: HttpContext) {
    return { plot: params.plot_id, crops: ['leek'] }
  }

  async create() {
    return 'a form'
  }

  async store({ params, request }: HttpContext) {
    const data = request.only(['kind'])
    return { plot: params.plot_id, kind: data.kind }
  }

  async show({ params }: HttpContext) {
    return { crop: params.id }
  }

  async edit({ params }: HttpContext) {
    return `a form for ${params.id}`
  }

  async update({ params, request }: HttpContext) {
    return { crop: params.id, kind: request.input('kind') }
  }

  async destroy({ response }: HttpContext) {
    response.status(204)
  }
}
