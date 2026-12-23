import type { HttpContext } from '@adonisjs/core/http'

import { changePlotValidator, createPlotValidator, listPlotsValidator } from '#validators/plot'

const plot = { id: 1, name: 'Corner', area: 12.5, free: false, tags: ['sun'] }

export default class PlotsController {
  async index({ request }: HttpContext) {
    const { limit = 10, tag } = await request.validateUsing(listPlotsValidator)
    return { plots: Array(Math.min(limit, 2)).fill(plot), tag }
  }

  async store({ request, response }: HttpContext) {
    const payload = await request.validateUsing(createPlotValidator)
    return response.created({ ...plot, id: 2, name: payload.name, area: payload.area ?? 1.5, soil: payload.soil })
  }

  async show({ params, response }: HttpContext) {
    if (params.id === 0) return response.notFound({ error: 'no such plot' })
    return { ...plot, id: params.id }
  }

  async update({ params, request }: HttpContext) {
    const { name } = await request.validateUsing(changePlotValidator)
    return { ...plot, id: params.id, name }
  }

  async destroy({ response }: HttpContext) {
    return response.noContent()
  }

  async photo({ request }: HttpContext) {
    const photo = request.file('photo')
    return { name: photo?.clientName, note: request.input('note') }
  }
}
