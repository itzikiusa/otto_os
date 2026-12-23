class StockController < ApplicationController
  def index
    render json: []
  end

  def new
    render plain: 'a form'
  end

  def create
    redirect_to '/canvas', status: :see_other
  end

  def show
    render json: { id: params[:id] }
  end

  def edit
    render plain: 'a form'
  end

  def update
    render json: { id: params[:id], colour: params[:colour] }
  end

  def destroy
    head :no_content
  end
end
