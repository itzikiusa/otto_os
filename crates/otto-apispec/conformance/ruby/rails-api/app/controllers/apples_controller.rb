class ApplesController < ApplicationController
  def create
    render json: { tree: params[:tree_id], weight: params[:weight] }, status: :created
  end

  def destroy
    head :no_content
  end
end
