class PagesController < ApplicationController
  def home
    render html: '<h1>Boathouse</h1>'.html_safe
  end

  def about
    render plain: 'About us'
  end

  def contact
    render plain: 'Knock on the door'
  end

  def echo
    render json: { method: request.request_method }
  end

  def empty
    head :no_content
  end

  def search
    render json: { q: params[:q], page: (params[:page] || 1).to_i }
  end

  def news
    render json: { year: params[:year], month: params[:month] }
  end

  def part
    render json: { code: params[:code] }
  end

  def range
    render json: [params[:from], params[:to]]
  end

  def file
    render json: { path: params[:path] }
  end

  def book
    render json: { section: params[:section], title: params[:title] }
  end

  def chart
    render json: { name: params[:name], format: params[:format] }
  end

  def berth
    render json: { dock: params[:dock_id], berth: params[:id] }
  end

  def rates
    render json: { rate: 3.5 }
  end

  def keys
    render json: { keys: 4 }
  end
end
