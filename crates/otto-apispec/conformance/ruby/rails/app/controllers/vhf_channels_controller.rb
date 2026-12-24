class VHFChannelsController < ApplicationController
  def index
    render json: [{ number: 16, name: params[:name] }]
  end
end
