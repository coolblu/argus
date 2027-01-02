#include <opencv2/core.hpp>
#include <opencv2/imgproc.hpp>
#include <opencv2/video/background_segm.hpp>
#include <libyuv/compare.h>
#include <algorithm>
#include <array>
#include <chrono>
#include <cstdint>
#include <bit>
#include <cstdlib>
#include <iostream>
#include <iterator>
#include <string>
#include <vector>

namespace {
static_assert(std::endian::native == std::endian::little);
using namespace std::chrono;
using Pixel = unsigned char;
constexpr int width = 48, height = 27, cells = width * height;
using Picture = std::array<Pixel, cells>;
enum Method { difference, yuv, mog, knn, exact, energy };

struct Reference {
    Method method;
    Picture base{}, prior{}, mask{}, confirmed{};
    cv::Ptr<cv::BackgroundSubtractor> model;
    cv::Mat fg{height, width, CV_8UC1, mask.data()};
    bool first = true;

    explicit Reference(Method m) : method(m) {
        if (m == mog) model = cv::createBackgroundSubtractorMOG2(120, 16.0, false);
        if (m == knn) model = cv::createBackgroundSubtractorKNN(120, 400.0, false);
    }

    bool changed(Pixel* pixels) {
        if (model) {
            model->apply(cv::Mat(height, width, CV_8UC1, pixels), fg);
            if (fg.data != mask.data()) std::abort();
        } else {
            if (first) {
                std::copy_n(pixels, cells, base.begin());
                first = false;
                return false;
            }
            if (method == yuv || method == energy) {
                const uint64_t ss = libyuv::ComputeSumSquareError(pixels, base.data(), cells);
                if (method == energy) {
                    std::copy_n(pixels, cells, base.begin());
                    return ss > 6*6*cells;
                }
                if (ss < 3*13*13) {
                    prior.fill(0);
                    return false;
                }
            }
            if (method == difference) {
                cv::absdiff(cv::Mat(height,width,CV_8UC1,pixels),cv::Mat(height,width,CV_8UC1,base.data()),fg);
                cv::threshold(fg, fg, 12, 255, cv::THRESH_BINARY);
                if (fg.data != mask.data()) std::abort();
            } else {
                for(int i=0;i<cells;++i)
                    mask[i] = std::abs(int(pixels[i])-int(base[i])) > 12 ? 255 : 0;
            }
            for(int i=0;i<cells;++i) {
                const int d=int(pixels[i])-int(base[i]);
                base[i] = static_cast<Pixel>(int(base[i])+std::clamp(d,-3,3));
            }
        }
        if (first) {first=false;return false;}
        int count=0;
        for(int i=0;i<cells;++i) {
            confirmed[i] = (prior[i] & mask[i]) != 0;
            count+=mask[i]!=0;
            prior[i]=mask[i];
        }
        if (count<3 || count>cells/2) return false;
        for(int y=1;y<height;++y)
            for(int x=1;x<width;++x) {
                const int i=y*width+x;
                if(confirmed[i]+confirmed[i-1]+confirmed[i-width]+confirmed[i-width-1]>=3) return true;
            }
        return false;
    }
};
}

int main(int argc,char** argv) {
    if(argc!=5) return 1;
    cv::setNumThreads(1);
    std::ios::sync_with_stdio(false);
    const std::string name(argv[4]);
    const Method m=name=="mog2"?mog:name=="knn"?knn:name=="opencv"?difference:
        name=="libyuv"?yuv:name=="energy"?energy:exact;
    const size_t period=std::stoul(argv[1]),passes=std::stoul(argv[2]),batch=std::stoul(argv[3]);
    std::vector<Pixel> data(std::istreambuf_iterator<char>(std::cin),{});
    if(data.empty() || data.size()>(128u<<20) || !period || period>data.size()/cells || !batch ||
       !passes || passes>200 || period%batch || data.size()%(period*cells)) return 1;
    const size_t size=data.size()/cells;
    std::vector<uint32_t> times;
    std::vector<Pixel> decisions;
    decisions.reserve(size);
    times.reserve(size/batch*passes);
    uint64_t checksum=0;
    for(size_t pass=0;pass<=passes;++pass) {
        cv::theRNG().state=12345;
        for(size_t pos=0;pos<size;pos+=period) {
            Reference detector(m);
            for(size_t n=pos;n<pos+period;n+=batch) {
                const auto start=steady_clock::now();
                uint64_t bits=0;
                for(size_t f=n;f<n+batch;++f) {
                    const bool decision=detector.changed(data.data()+f*cells);
                    bits=3*bits+decision;
                    if(pass==0) decisions.push_back(decision);
                }
                checksum+=bits;
                const auto elapsed=duration_cast<nanoseconds>(steady_clock::now()-start).count();
                if(pass!=0) times.push_back(static_cast<uint32_t>(elapsed));
            }
        }
    }
    std::cerr << checksum << "\n";
    std::cout.write(reinterpret_cast<const char*>(decisions.data()), decisions.size());
    std::cout.write(reinterpret_cast<const char*>(times.data()), times.size()*sizeof(uint32_t));
}
