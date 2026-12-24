class TackleController < ApplicationController
  def show
    render json: { id: params[:id], line: params[:tackle_id] }
  end
end
