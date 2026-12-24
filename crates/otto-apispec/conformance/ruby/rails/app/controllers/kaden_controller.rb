class KadenController < ApplicationController
  def show
    render json: { kade: params[:id] }
  end

  def boats
    render json: { kade: params[:kade_id], boats: [] }
  end
end
